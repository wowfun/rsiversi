//! Bounded orchestration over the Context-owned pure summary protocol.

use super::{
    AgentCompositionPin, AttemptSlot, CancellationToken, DriveFailure, Driver, ModelAttempt,
    ModelContextState, TurnClaim, ai_failure, context_failure, failed, failure_outcome, fatal,
};
use rsi_agent_composition_protocol::EffectiveStepCatalog;
use rsi_agent_session_protocol::{CompactionTrigger, ModelPurpose, StepToolName};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct StepTools {
    pub(super) names: Option<Arc<[StepToolName]>>,
    pub(super) order: ToolOrder,
}

#[derive(Default)]
pub(super) enum ToolOrder {
    #[default]
    Registered,
    ByName,
    Ranked(Vec<usize>),
}

impl ToolOrder {
    pub(super) fn from_prompt(
        admitted: &[StepToolName],
        order: Option<Vec<usize>>,
    ) -> rsi_agent_composition_protocol::ContributionResult<Self> {
        let Some(order) = order else {
            return Ok(Self::ByName);
        };
        let invalid = || {
            rsi_agent_composition_protocol::ContributionError::Invalid(
                "prompt Tool order differs from admitted names".into(),
            )
        };
        if order.len() != admitted.len() {
            return Err(invalid());
        }
        // Invert the permutation once. Routing can hide some of its entries.
        let mut positions = vec![usize::MAX; admitted.len()];
        for (rank, index) in order.into_iter().enumerate() {
            let position = positions.get_mut(index).ok_or_else(invalid)?;
            if *position != usize::MAX {
                return Err(invalid());
            }
            *position = rank;
        }
        Ok(Self::Ranked(positions))
    }
}

fn options_failure(
    error: &rsi_ai_protocol::SemanticError,
) -> rsi_agent_session_protocol::TurnOutcome {
    let code = match error.code() {
        "request.too_large" | "request.too_many_tools" | "request.tool_schemas_too_large" => {
            "context.limit"
        }
        "request.invalid_settings" | "reasoning_effort.invalid" => "model.settings",
        _ => "context.options",
    };
    failure_outcome(code, error.to_string())
}

pub(super) fn admitted_options(
    budget: &rsi_agent_context::ContextBudget,
    composition: &AgentCompositionPin,
    model: &rsi_agent_session_protocol::ModelSelection,
    output_cap: Option<u32>,
    selected_tools: StepTools,
) -> std::result::Result<
    (
        rsi_ai_protocol::LanguageRequestOptions,
        rsi_agent_context::ContextCredit,
        EffectiveStepCatalog,
    ),
    rsi_agent_session_protocol::TurnOutcome,
> {
    let (mut definitions, catalog) = composition
        .model_tools(selected_tools.names)
        .map_err(|error| failure_outcome("context.capacity", error.to_string()))?;
    let mut settings = rsi_ai_protocol::LanguageSettings::default()
        .with_optional_reasoning_effort(model.reasoning_effort.clone());
    if let Some(cap) = output_cap {
        settings = settings
            .with_max_output_tokens(cap)
            .map_err(|error| options_failure(&error))?;
    }
    match selected_tools.order {
        ToolOrder::Registered => {}
        ToolOrder::ByName => definitions.sort_unstable_by(|a, b| a.name().cmp(b.name())),
        ToolOrder::Ranked(positions) => definitions.sort_by_cached_key(|tool| {
            catalog
                .position(tool.name())
                .map_or(usize::MAX, |index| positions[index])
        }),
    }
    let options = rsi_ai_protocol::LanguageRequestOptions::new(
        definitions,
        rsi_ai_protocol::ToolChoice::Auto,
        Vec::new(),
        rsi_ai_protocol::ResponseFormat::Text,
        settings,
        Vec::new(),
    )
    .map_err(|error| options_failure(&error))?;
    let credit = budget.reserve(options.encoded_weight()).map_err(|_| {
        failure_outcome(
            "context.capacity",
            "request options exceed Context capacity",
        )
    })?;
    Ok((options, credit, catalog))
}

pub(super) struct PreparedRequestOptions {
    pub(super) catalog: EffectiveStepCatalog,
    pub(super) profile: rsi_ai_protocol::LanguageProfile,
    pub(super) options: rsi_ai_protocol::LanguageRequestOptions,
    _credit: rsi_agent_context::ContextCredit,
}

enum CompactionStep {
    Prepared(Box<rsi_agent_context::PlannedCompaction>),
    Required(CompactionTrigger),
}

impl CompactionStep {
    fn recovery(
        result: &ModelAttempt,
        fold: &ModelContextState,
        prepared: &PreparedRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
    ) -> Result<Option<Self>, rsi_agent_context::ContextError> {
        use rsi_agent_context::ContextError;
        match result {
            ModelAttempt::ContextLimit => Ok(Some(Self::Required(
                CompactionTrigger::ProviderContextLimit,
            ))),
            ModelAttempt::Incomplete { recover: true } => match fold.plan_compaction(
                &prepared.options,
                model,
                &prepared.profile,
                Some(CompactionTrigger::CanonicalLimit),
                false,
            ) {
                Ok(Some(plan)) => Ok(Some(Self::Prepared(Box::new(plan)))),
                Ok(None) | Err(ContextError::TooLarge | ContextError::Capacity) => Ok(None),
                Err(error) => Err(error),
            },
            _ => Ok(None),
        }
    }
}

impl Driver {
    #[allow(clippy::result_large_err)] // Reuse the drive's owned failure value without adding allocation to request preparation.
    pub(super) fn prepare_request_options(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        model: &rsi_agent_session_protocol::ModelSelection,
        selected_tools: StepTools,
    ) -> std::result::Result<PreparedRequestOptions, DriveFailure> {
        let profile = self
            .language
            .describe(&model.model)
            .map_err(|error| ai_failure(&error))?
            .into_profile();
        let (options, credit, catalog) = admitted_options(
            &self.context_budget,
            composition,
            model,
            claim
                .header()
                .settings()
                .output_budgets()
                .cap(&model.model)
                .or(profile.default_output_tokens()),
            selected_tools,
        )
        .map_err(DriveFailure::Turn)?;
        profile
            .validate_output_cap(options.settings())
            .map_err(|error| failed("model.settings", error.to_string()))?;
        Ok(PreparedRequestOptions {
            catalog,
            profile,
            options,
            _credit: credit,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_model_attempt(
        &self,
        claim: &TurnClaim,
        prepared: &PreparedRequestOptions,
        fold: &mut ModelContextState,
        model: &rsi_agent_session_protocol::ModelSelection,
        origin: &mut rsi_ai_protocol::LanguageCallOrigin,
        slot: &AttemptSlot,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<ModelAttempt, DriveFailure> {
        let PreparedRequestOptions {
            profile, options, ..
        } = prepared;
        self.sync_fold(claim, fold).await?;
        let request = if matches!(slot, AttemptSlot::First) {
            use rsi_agent_context::{
                ContextPreparation as Prepared, ContextPreparationError as Failure,
            };
            match fold.prepare(options.clone(), &model.model, profile) {
                Ok(Prepared::Request(request)) => request,
                Ok(Prepared::Compaction(planned)) => {
                    self.compact(
                        claim,
                        fold,
                        options,
                        model,
                        profile,
                        CompactionStep::Prepared(planned),
                        cancellation,
                        stop,
                    )
                    .await?;
                    fold.build(options.clone(), &model.model, profile)
                        .map_err(|error| context_failure("context.limit", &error))?
                }
                Err(Failure::Compaction(rsi_agent_context::ContextError::Capacity))
                    if !fold.raw_pressure().is_some_and(
                        rsi_agent_context::RawContextPressure::requires_compaction,
                    ) =>
                {
                    eprintln!("optional context compaction declined: context.capacity");
                    fold.build(options.clone(), &model.model, profile)
                        .map_err(|error| context_failure("context.limit", &error))?
                }
                Err(Failure::Request(error)) => {
                    return Err(context_failure("context.limit", &error));
                }
                Err(Failure::Compaction(error)) => return Err(compaction_failure(&error)),
            }
        } else {
            fold.build(options.clone(), &model.model, profile)
                .map_err(|error| context_failure("context.limit", &error))?
        };
        let result = self
            .run_model_effect(
                claim,
                request,
                ModelPurpose::Conversation,
                fold,
                model,
                profile,
                origin,
                slot,
                cancellation,
                stop,
            )
            .await?;
        let Some(recovery) = CompactionStep::recovery(&result, fold, prepared, &model.model)
            .map_err(|error| compaction_failure(&error))?
        else {
            return Ok(result);
        };
        self.compact(
            claim,
            fold,
            options,
            model,
            profile,
            recovery,
            cancellation,
            stop,
        )
        .await?;
        let request = fold
            .build(options.clone(), &model.model, profile)
            .map_err(|error| context_failure("context.limit", &error))?;
        // This is the single ordinary resubmission. It cannot reopen the ordinary
        // retry series after capacity recovery, including on undispatched errors.
        self.run_model_effect(
            claim,
            request,
            ModelPurpose::Conversation,
            fold,
            model,
            profile,
            origin,
            &AttemptSlot::Final,
            cancellation,
            stop,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn compact(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        options: &rsi_ai_protocol::LanguageRequestOptions,
        model: &rsi_agent_session_protocol::ModelSelection,
        profile: &rsi_ai_protocol::LanguageProfile,
        mut next_plan: CompactionStep,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<(), DriveFailure> {
        let raw_pressure = fold
            .raw_pressure()
            .is_some_and(rsi_agent_context::RawContextPressure::requires_compaction);
        let mut attempt = 0;
        loop {
            let before_pressure = fold.raw_pressure();
            let planned = match next_plan {
                CompactionStep::Prepared(plan) => *plan,
                CompactionStep::Required(trigger) => fold
                    .plan_compaction(options, &model.model, profile, Some(trigger), attempt > 0)
                    .map_err(|error| compaction_failure(&error))?
                    .ok_or_else(|| {
                        failed(
                            "context.limit",
                            "selected builder cannot compact this input",
                        )
                    })?,
            };
            let trigger = planned.plan.trigger.clone();
            match self
                .run_model_effect(
                    claim,
                    planned.request,
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    fold,
                    model,
                    profile,
                    &mut rsi_ai_protocol::LanguageCallOrigin {
                        active_session: true,
                        session_id: Some(claim.session_id().to_string()),
                        purpose: Some("compaction".into()),
                        tool_replay: None,
                    },
                    &AttemptSlot::Final,
                    cancellation,
                    stop,
                )
                .await?
            {
                ModelAttempt::Incomplete { .. } => {
                    return Err(failed(
                        "context.compaction_failed",
                        "summary reached its output limit",
                    ));
                }
                ModelAttempt::Output { .. } => {
                    // A steering message accepted during the summary must enter
                    // before the resumed ordinary request is prepared.
                    self.turns
                        .claim_pending_step_messages(claim)
                        .await
                        .map_err(fatal)?;
                    self.sync_fold(claim, fold).await?;
                    if raw_pressure
                        && let Some(after) = fold.raw_pressure()
                        && after.exceeds_target()
                    {
                        if !before_pressure.is_some_and(|before| after.reduced_from(before)) {
                            return Err(failed(
                                "context.limit",
                                "Raw context pressure cannot be reduced while preserving protected input",
                            ));
                        }
                        next_plan = CompactionStep::Required(CompactionTrigger::CanonicalLimit);
                        attempt = 0;
                        continue;
                    }
                    return Ok(());
                }
                ModelAttempt::ContextLimit if attempt == 0 => {
                    next_plan = CompactionStep::Required(trigger);
                    attempt = 1;
                }
                ModelAttempt::ContextLimit | ModelAttempt::Retry(_) => {
                    return Err(failed(
                        "context.limit",
                        "bounded summary input still exceeds provider capacity",
                    ));
                }
            }
        }
    }
}

fn compaction_failure(error: &rsi_agent_context::ContextError) -> DriveFailure {
    let code = match error {
        rsi_agent_context::ContextError::Capacity => "context.capacity",
        rsi_agent_context::ContextError::TooLarge => "context.limit",
        rsi_agent_context::ContextError::Invalid(_)
        | rsi_agent_context::ContextError::CheckpointPendingModel => "context.compaction_failed",
    };
    failed(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{
        HostedTool, LanguageRequestOptions, LanguageSettings, ResponseFormat, ToolChoice,
    };

    #[test]
    fn only_assembled_requests_default_to_name_order() {
        use rsi_tools_protocol::ToolDefinition;
        let registered = ["z", "a", "A"];
        let pin = crate::tests::context_pin_with_tools(
            registered
                .iter()
                .map(|name| ToolDefinition::new(*name, "", true.into()).unwrap())
                .collect(),
        );
        let admitted: Arc<[StepToolName]> = ["A", "a", "z"]
            .map(|name| StepToolName::new(name).unwrap())
            .into();
        let model = rsi_agent_session_protocol::ModelSelection {
            model: rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            reasoning_effort: None,
        };
        let ranked = |indices| ToolOrder::from_prompt(&admitted, Some(indices));
        assert!(ranked(vec![2, 2, 1]).is_err());
        assert!(ranked(vec![2, 1, 3]).is_err());
        for (order, expected) in [
            (ToolOrder::Registered, registered),
            (
                ToolOrder::from_prompt(&admitted, None).unwrap(),
                ["A", "a", "z"],
            ),
            (ranked(vec![1, 2, 0]).unwrap(), ["a", "z", "A"]),
        ] {
            let tools = StepTools {
                names: Some(Arc::clone(&admitted)),
                order,
            };
            let budget = rsi_agent_context::ContextBudget::default();
            let (options, _credit, catalog) =
                admitted_options(&budget, &pin, &model, None, tools).unwrap();
            let request = rsi_ai_protocol::LanguageRequest::new_with_options(
                vec![rsi_ai_protocol::Message::user_text("work").unwrap()],
                options,
            )
            .unwrap();
            assert!(
                request
                    .tools()
                    .iter()
                    .map(ToolDefinition::name)
                    .eq(expected)
            );
            assert!(admitted.iter().all(|name| catalog.admits(name.as_str())));
            assert!(!catalog.admits("unlisted"));
        }
    }

    #[test]
    fn only_selected_tools_consume_request_credit_in_presentation_order() {
        use rsi_agent_context::ContextBudget;
        use rsi_tools_protocol::ToolDefinition;
        let large = ToolDefinition::new(
            "omitted",
            "",
            serde_json::json!({"description": "x".repeat(64 * 1024)}),
        )
        .unwrap();
        let small = |name| ToolDefinition::new(name, "", true.into()).unwrap();
        let pin =
            crate::tests::context_pin_with_tools(vec![small("b"), large, small("c"), small("a")]);
        let model = rsi_agent_session_protocol::ModelSelection {
            model: rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            reasoning_effort: None,
        };
        let selected: Arc<[StepToolName]> = ["a", "b", "c"]
            .map(|name| StepToolName::new(name).unwrap())
            .into();
        let prepare = |budget: &ContextBudget| {
            admitted_options(
                budget,
                &pin,
                &model,
                None,
                StepTools {
                    names: Some(Arc::clone(&selected)),
                    order: ToolOrder::Ranked(vec![usize::MAX, usize::MAX, 0]),
                },
            )
        };
        let budget = ContextBudget::new(4096).unwrap();
        let (options, credit, _) = prepare(&budget).unwrap();
        let weight = options.encoded_weight();
        assert_eq!(budget.used(), weight);
        let request = rsi_ai_protocol::LanguageRequest::new_with_options(
            vec![rsi_ai_protocol::Message::user_text("work").unwrap()],
            options,
        )
        .unwrap();
        assert!(
            request
                .tools()
                .iter()
                .map(ToolDefinition::name)
                .eq(["c", "b", "a"])
        );
        drop(request);
        drop(credit);
        assert_eq!(budget.used(), 0);
        assert!(admitted_options(&budget, &pin, &model, None, StepTools::default()).is_err());
        assert_eq!(budget.used(), 0);
        let exact = ContextBudget::new(weight).unwrap();
        assert_eq!(prepare(&exact).unwrap().1.bytes(), weight);
        let short = ContextBudget::new(weight - 1).unwrap();
        assert!(prepare(&short).is_err());
        assert_eq!(short.used(), 0);
    }

    #[test]
    fn request_owned_tool_missing_from_presentation_order_remains_admitted() {
        let pin = crate::tests::context_pin()
            .with_output_contract(
                "fixture",
                rsi_agent_session_protocol::OutputContract::new(
                    serde_json::json!({"type":"object"}),
                )
                .unwrap(),
            )
            .unwrap();
        let budget = rsi_agent_context::ContextBudget::default();
        let model = rsi_agent_session_protocol::ModelSelection {
            model: rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            reasoning_effort: None,
        };
        let step = |names| StepTools {
            names,
            order: ToolOrder::Ranked(Vec::new()),
        };
        let (options, _, _) = admitted_options(&budget, &pin, &model, None, step(None)).unwrap();
        let options = rsi_ai_protocol::LanguageRequest::new_with_options(
            vec![rsi_ai_protocol::Message::user_text("work").unwrap()],
            options,
        )
        .unwrap();
        assert_eq!(options.tools().len(), 1);
        assert_eq!(
            options.tools()[0].name(),
            rsi_agent_session_protocol::REPORT_RESULT_TOOL
        );
        let (restricted, _, _) =
            admitted_options(&budget, &pin, &model, None, step(Some(Arc::default()))).unwrap();
        let restricted = rsi_ai_protocol::LanguageRequest::new_with_options(
            vec![rsi_ai_protocol::Message::user_text("work").unwrap()],
            restricted,
        )
        .unwrap();
        assert!(
            restricted.tools().is_empty(),
            "fallback must not expand the selected subset"
        );
    }

    #[test]
    fn options_retain_their_credit_during_request_recovery() {
        let pin = crate::tests::context_pin();
        let budget = rsi_agent_context::ContextBudget::new(8192).unwrap();
        let model = rsi_agent_session_protocol::ModelSelection {
            model: rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            reasoning_effort: None,
        };
        let (options, credit, _) =
            admitted_options(&budget, &pin, &model, None, StepTools::default()).unwrap();
        let weight = options.encoded_weight();
        assert_eq!(credit.bytes(), weight);
        assert_eq!(budget.used(), weight);
        let message = rsi_ai_protocol::Message::user_text("work").unwrap();
        let request_weight = weight - 2
            + serde_json::to_vec(std::slice::from_ref(&message))
                .unwrap()
                .len();
        let request_credit = budget.reserve(request_weight).unwrap();
        let request =
            rsi_ai_protocol::LanguageRequest::new_with_options(vec![message], options.clone())
                .unwrap()
                .with_retention(request_credit);
        assert_eq!(request.encoded_weight(), request_weight);
        assert_eq!(budget.used(), weight + request_weight);
        drop(request);
        assert_eq!(
            budget.used(),
            weight,
            "recovery options lost their admission"
        );
        drop(options);
        drop(credit);
        assert_eq!(budget.used(), 0);
        let held = budget.reserve(budget.maximum()).unwrap();
        assert!(
            matches!(admitted_options(&budget, &pin, &model, None, StepTools::default()), Err(rsi_agent_session_protocol::TurnOutcome::Failed { code, .. }) if code == "context.capacity")
        );
        assert_eq!(budget.used(), budget.maximum());
        drop(held);
    }

    #[test]
    fn options_errors_distinguish_capacity_settings_and_invalid_controls() {
        let options = |tools, hosted| {
            LanguageRequestOptions::new(
                tools,
                ToolChoice::Auto,
                hosted,
                ResponseFormat::Text,
                LanguageSettings::default(),
                vec![],
            )
        };
        let tool = rsi_tools_protocol::ToolDefinition::new(
            "read",
            "Read",
            serde_json::json!({"type":"object"}),
        )
        .unwrap();
        let too_many = options(vec![tool; rsi_ai_protocol::MAX_TOOLS + 1], vec![]).unwrap_err();
        let hosted =
            options(vec![], vec![HostedTool::WebSearch { max_uses: Some(0) }]).unwrap_err();
        let settings = LanguageSettings::default()
            .with_max_output_tokens(0)
            .unwrap_err();
        for (error, expected) in [
            (too_many, "context.limit"),
            (hosted, "context.options"),
            (settings, "model.settings"),
        ] {
            assert!(
                matches!(options_failure(&error), rsi_agent_session_protocol::TurnOutcome::Failed { code, .. } if code == expected)
            );
        }
    }
}
