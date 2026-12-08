//! One `(ip, service)` registration: its state machine and the task that runs it.

pub(crate) mod machine;
pub(crate) mod task;

/// Unique identifier for a speaker/service registration
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegistrationId(u64);

impl RegistrationId {
    /// Create a new RegistrationId with the given value
    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

impl std::fmt::Display for RegistrationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "reg-{}", self.0)
    }
}
