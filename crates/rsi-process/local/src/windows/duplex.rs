//! Bounded ongoing pipes over the same Windows process/Job admission owner.
use super::{Child, Service, drain, io_error, settle_job, settle_pipes};
use crate::duplex::input::{Input, write_input};
use crate::duplex::output::Output;
use rsi_process::{
    DuplexControl, DuplexInput, DuplexOutput, DuplexProcessSpec, ManagedDuplexProcess,
    ProcessControl, ProcessOutcome, ProcessOutput, Result,
};
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
#[derive(Debug)]
struct Control {
    child: Arc<Child>,
    input: Arc<Input<OwnedSemaphorePermit>>,
    output: Arc<Output<OwnedSemaphorePermit>>,
}
#[async_trait::async_trait]
impl DuplexControl for Control {
    fn pid(&self) -> u32 {
        self.child.pid
    }
    fn stdin(&self) -> Arc<dyn DuplexInput> {
        self.input.clone()
    }
    fn stdout(&self) -> Arc<dyn DuplexOutput> {
        self.output.clone()
    }
    fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.child.stderr.clone()
    }
    fn terminate(&self) {
        self.child.terminate();
    }
    async fn wait(&self) -> Result<ProcessOutcome> {
        ProcessControl::wait(self.child.as_ref()).await
    }
    async fn wait_settlement(&self) -> Result<()> {
        loop {
            let notified = self.child.settled.notified();
            if let Some(result) = self
                .child
                .settlement
                .lock()
                .expect("Windows duplex settlement")
                .clone()
            {
                return result;
            }
            notified.await;
        }
    }
}
impl Service {
    pub(crate) async fn spawn_duplex(
        self: &Arc<Self>,
        spec: DuplexProcessSpec,
    ) -> Result<ManagedDuplexProcess> {
        let budget = spec.stdout_buffer_bytes;
        let (mut process, child, _, grace) = self.start(spec.into_process_spec(), false).await?;
        let stdin = process
            .stdin
            .take()
            .expect("successful piped spawn retains stdin");
        let stdout = process
            .stdout
            .take()
            .expect("successful piped spawn retains stdout");
        let stderr = process
            .stderr
            .take()
            .expect("successful piped spawn retains stderr");
        let (input, messages) = Input::new(child.stderr.reservation().clone());
        let (output, writer) = Output::new(budget, child.stderr.reservation().clone());
        let input_task = tokio::spawn(write_input(stdin, messages, child.stop.clone()));
        let state = child.clone();
        let out_task = tokio::spawn(writer.drain(stdout, child.stop.clone()));
        let err_task = tokio::spawn(drain(stderr, child.stderr.clone()));
        tokio::spawn(async move {
            let status = process.wait().await.map_err(io_error);
            let settled = settle_job(&state.job).await;
            input_task.abort();
            let _ = input_task.await;
            let pipes = settle_pipes(out_task, err_task, grace).await;
            // Explicit output cancellation may be a protocol error while the Job
            // and every pipe task have independently confirmed resource settlement.
            let resources_settled = status.is_ok() && settled.is_ok();
            let outcome = status.and_then(|status| {
                settled.and(pipes).map(|()| ProcessOutcome {
                    exit_code: status.code(),
                    signal: None,
                })
            });
            state.finish(outcome, resources_settled);
        });
        Ok(ManagedDuplexProcess::new(Arc::new(Control {
            child,
            input,
            output,
        })))
    }
}

#[cfg(test)]
mod tests;
