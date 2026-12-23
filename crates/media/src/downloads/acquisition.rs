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
/// How long an automatic download waits for sources that do not answer.
const UNREACHABLE_PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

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
                if job.attempts >= job.max_attempts {
                    if self.service.start_next_release(&payload.request_id, &message).await.unwrap_or(false) {
                        return JobResult::Failed(message);
                    }
                    if let Err(mark_error) = self.service.fail_torrent_acquisition(&payload.request_id, &message).await {
                        return JobResult::fail(format!("{message}; {mark_error}"));
                    }
                }
                JobResult::Failed(message)
            }
        }
    }
}

/// The `auto_select_release` job: search for releases of a request and start
/// the best one, so a requested film downloads without anyone choosing.
pub struct AutoSelectHandler {
    service: Service,
    gate: Arc<dyn VpnGate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoPayload {
    request_id: String,
}

impl AutoSelectHandler {
    pub fn new(service: Service, gate: Arc<dyn VpnGate>) -> Self {
        Self { service, gate }
    }
}

#[async_trait]
impl JobHandler for AutoSelectHandler {
    async fn handle(&self, job: &Job) -> JobResult {
        let payload: AutoPayload = match job.payload.as_ref().map(|raw| serde_json::from_str(raw.get())) {
            Some(Ok(payload)) => payload,
            _ => return JobResult::fail("decode automatic download job"),
        };
        let waiting = || {
            let reason = self.gate.closed_reason();
            JobResult::wait(if reason.trim().is_empty() { "VPN is not connected; the search is safely paused".to_string() } else { reason }, VPN_WAIT)
        };
        if self.gate.net().is_none() {
            return waiting();
        }
        match self.service.acquire_best_release(&payload.request_id, "system:auto-download", false).await {
            // Cancelled, or someone chose a release meanwhile: nothing left to do.
            Ok(_) | Err(AppError::NotFound) => JobResult::Succeeded,
            Err(AppError::VpnClosed(_)) => waiting(),
            // The sources did not answer. That usually passes, for example
            // right after the VPN connected; look again, less and less often.
            Err(AppError::Unreachable(reason)) => {
                let waited = (chrono::Utc::now() - job.created_at).to_std().unwrap_or_default();
                if waited < UNREACHABLE_PATIENCE {
                    return JobResult::wait(reason, (waited / 2).clamp(Duration::from_secs(10), Duration::from_secs(30 * 60)));
                }
                match self.service.fail_request_search(&payload.request_id, "system:auto-download", &reason).await {
                    Ok(_) => JobResult::Succeeded,
                    Err(error) => JobResult::fail(error),
                }
            }
            // No release fits. The request was failed with that reason; searching again at once finds the same.
            Err(AppError::Conflict(_)) => JobResult::Succeeded,
            Err(error) => {
                let message = error.to_string();
                // Out of attempts: fail the request so it does not sit in "searching".
                if job.attempts >= job.max_attempts
                    && let Err(mark_error) =
                        self.service.fail_request_search(&payload.request_id, "system:auto-download", &message).await
                {
                    return JobResult::fail(format!("{message}; {mark_error}"));
                }
                JobResult::Failed(message)
            }
        }
    }
}
