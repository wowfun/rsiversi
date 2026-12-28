use super::{Arc, Deserialize, ManagedProvider, ManagedProviders, Result, Serialize};
use rsi_api_protocol::{ApiRegistrar, ApiRegistration, json_handler};
use rsi_configuration_api::ProvidersOperation;
#[derive(Serialize)]
enum Never {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quota {
    deployment: String,
    expected_revision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    expected_revision: String,
    deployments: Vec<ManagedProvider>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    expected_revision: String,
    deployment: String,
    remove_credential: bool,
}
pub(super) fn register(
    registrar: &dyn ApiRegistrar,
    owner: Arc<ManagedProviders>,
) -> Result<Vec<ApiRegistration>> {
    let account = owner.clone();
    let quota = registrar.register(
        ProvidersOperation::Quota.spec(),
        json_handler(move |context, input: Quota| {
            let service = account.clone();
            async move {
                service
                    .quota(&context.origin, &input.deployment, &input.expected_revision)
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let discovery = owner.clone();
    let discover = registrar.register(
        ProvidersOperation::Discover.spec(),
        json_handler(
            move |context, input: rsi_configuration_api::DiscoveryInput| {
                let service = discovery.clone();
                async move {
                    service
                        .discover_with_secret(&context.origin, input.request, input.secret)
                        .await
                        .map(Ok::<_, Never>)
                }
            },
        ),
    )?;
    let service = owner.clone();
    let read = registrar.register(
        ProvidersOperation::Read.spec(),
        json_handler(move |context, _: Empty| {
            let service = service.clone();
            async move { service.snapshot(&context.origin).map(Ok::<_, Never>) }
        }),
    )?;
    let service = owner.clone();
    let remove = registrar.register(
        ProvidersOperation::Remove.spec(),
        json_handler(move |context, input: Removal| {
            let service = service.clone();
            async move {
                let change = super::Change::Remove {
                    deployment: input.deployment,
                    remove_credential: input.remove_credential,
                };
                service
                    .change(&context.origin, &input.expected_revision, change)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let replace = registrar.register(
        ProvidersOperation::Replace.spec(),
        json_handler(move |context, input: Replace| {
            let service = owner.clone();
            async move {
                service
                    .replace(&context.origin, &input.expected_revision, input.deployments)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    Ok(vec![read, replace, remove, discover, quota])
}
