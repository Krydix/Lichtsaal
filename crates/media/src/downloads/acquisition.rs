//! The `acquire_release` job: start the torrent of a selected release, or
//! wait while the VPN gate is closed.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use serde::Deserialize;

use super::Supervisor;
use crate::{
    app::{Job, Service},
    error::AppError,
    jobs::{JobHandler, JobResult},
    ports::VpnGate,
};

const VPN_WAIT: Duration = Duration::from_secs(15 * 60);

pub struct AcquisitionHandler {
    service: Service,
    gate: Arc<dyn VpnGate>,
    supervisor: Supervisor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    request_id: String,
    candidate_id: String,
}

impl AcquisitionHandler {
    pub fn new(service: Service, gate: Arc<dyn VpnGate>, supervisor: Supervisor) -> Self {
        Self { service, gate, supervisor }
    }

    /// Parks the request in `awaiting_vpn` with a visible reason. The job
    /// is woken as soon as the gate opens again.
    async fn wait_for_vpn(&self, request_id: &str, fallback: &str) -> JobResult {
        let reason = self.gate.closed_reason();
        let reason = if reason.trim().is_empty() { fallback.to_string() } else { reason };
        match self.service.mark_request_awaiting_vpn(request_id, &reason).await {
            Ok(_) => JobResult::wait(reason, VPN_WAIT),
            Err(error) => JobResult::fail(error),
        }
    }
}

#[async_trait]
impl JobHandler for AcquisitionHandler {
    async fn handle(&self, job: &Job) -> JobResult {
        let payload: Payload = match job.payload.as_ref().map(|raw| serde_json::from_str(raw.get())) {
            Some(Ok(payload)) => payload,
            Some(Err(error)) => return JobResult::fail(format!("decode acquisition job: {error}")),
            None => return JobResult::fail("decode acquisition job: payload is missing"),
        };
        if self.gate.net().is_none() {
            return self.wait_for_vpn(&payload.request_id, "VPN is not connected; acquisition is safely paused").await;
        }
        match self.supervisor.queue(&payload.request_id, &payload.candidate_id).await {
            Ok(_) => JobResult::Succeeded,
            Err(AppError::VpnClosed(_)) => self.wait_for_vpn(&payload.request_id, "VPN gate closed before torrent startup completed").await,
            Err(error) => {
                let message = error.to_string();
                if job.attempts >= job.max_attempts
                    && let Err(mark_error) = self.service.fail_torrent_acquisition(&payload.request_id, &message).await
                {
                    return JobResult::fail(format!("{message}; {mark_error}"));
                }
                JobResult::Failed(message)
            }
        }
    }
}
