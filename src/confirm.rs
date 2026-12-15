
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ConfirmRequest {
    pub tool: String,
    pub summary: String,
    pub args_pretty: String,
    pub client: String,
    pub transport: String,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Approved,
    Declined,
    TimedOut,
    Unavailable(String),
}

pub trait Confirmer: Send + Sync {
    fn confirm(&self, req: &ConfirmRequest) -> ConfirmOutcome;
}

pub struct DenyAll;

impl Confirmer for DenyAll {
    fn confirm(&self, _req: &ConfirmRequest) -> ConfirmOutcome {
        ConfirmOutcome::Unavailable("no confirmation UI available".into())
    }
}
