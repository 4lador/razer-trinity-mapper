use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};
use trinity_core::error::DomainError;

/// Why the daemon could not access the uinput virtual device
/// subsystem — carried in `Status` so the GUI can offer the matching
/// one-click fix instead of a bare error string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessProblem {
    /// `/dev/uinput` exists but is not writable: the `uinput` group
    /// is missing and the logind ACL is not applied (yet).
    UinputPermissionDenied,
    /// `/dev/uinput` does not exist: the `uinput` kernel module is
    /// not loaded.
    UinputModuleMissing,
}

impl fmt::Display for AccessProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UinputPermissionDenied => {
                write!(f, "/dev/uinput is not writable (uinput group or ACL)")
            }
            Self::UinputModuleMissing => write!(f, "uinput kernel module not loaded"),
        }
    }
}

/// Use case or adapter runtime error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppError {
    Domain(DomainError),
    Port(String),
    NotFound(String),
    InvalidState(String),
    /// A device access problem the GUI can remediate (see
    /// [`AccessProblem`]).
    Access(AccessProblem),
    /// The event source device disappeared (unplug, suspend): the
    /// reader behind the source is gone and only a re-grab can
    /// restore it.
    SourceLost(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(err) => write!(f, "domain error: {err}"),
            Self::Port(message) => write!(f, "adapter error: {message}"),
            Self::NotFound(what) => write!(f, "not found: {what}"),
            Self::InvalidState(message) => write!(f, "invalid state: {message}"),
            Self::Access(AccessProblem::UinputPermissionDenied) => {
                write!(f, "device access: /dev/uinput permission denied")
            }
            Self::Access(AccessProblem::UinputModuleMissing) => {
                write!(f, "device access: uinput kernel module not loaded")
            }
            Self::SourceLost(detail) => write!(f, "event source lost: {detail}"),
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Domain(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DomainError> for AppError {
    fn from(err: DomainError) -> Self {
        Self::Domain(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_problems_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&AccessProblem::UinputPermissionDenied).unwrap(),
            "\"uinput_permission_denied\""
        );
        assert_eq!(
            serde_json::to_string(&AccessProblem::UinputModuleMissing).unwrap(),
            "\"uinput_module_missing\""
        );
    }

    #[test]
    fn access_errors_display_the_remediation_context() {
        assert_eq!(
            AppError::Access(AccessProblem::UinputPermissionDenied).to_string(),
            "device access: /dev/uinput permission denied"
        );
        assert_eq!(
            AppError::Access(AccessProblem::UinputModuleMissing).to_string(),
            "device access: uinput kernel module not loaded"
        );
    }
}
