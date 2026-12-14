//! IPC protocol: JSON lines over a Unix socket, shared GUI/daemon contract.

use serde::{Deserialize, Serialize};

use crate::error::AccessProblem;

/// Request sent to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    GetStatus,
    SetEnabled { enabled: bool },
    ListProfiles,
    GetProfile { name: String },
    SaveProfile { profile: ProfileDto },
    SetProfile { name: String },
    DeleteProfile { name: String },
    RenameProfile { from: String, to: String },
    BeginCalibration,
    CancelCalibration,
    FinishCalibration,
    Shutdown,
}

/// Response from the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error { message: String },
    Status(Status),
    Profiles { names: Vec<String> },
    Profile { profile: ProfileDto },
}

/// Snapshot of the daemon state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Status {
    pub device_present: bool,
    pub enabled: bool,
    pub calibrated: bool,
    pub profile: Option<String>,
    pub calibrating: bool,
    pub current_button: Option<u8>,
    pub captured_count: usize,
    pub total_buttons: usize,
    /// True while the device was lost and the daemon re-grabs it
    /// automatically (defaults to false for daemons older than the
    /// re-grab feature).
    #[serde(default)]
    pub recovering: bool,
    /// Why the engine could not access `/dev/uinput`, when the daemon
    /// knows — the GUI offers the matching fix (defaults to null for
    /// daemons older than this field).
    #[serde(default)]
    pub access_hint: Option<AccessProblem>,
    pub error: Option<String>,
    /// When the error occurred, pre-formatted as `YYYY-MM-DD HH:MM:SS`.
    pub error_at: Option<String>,
}

/// IPC-serializable profile (domain types do not depend on serde).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProfileDto {
    pub name: String,
    pub buttons: Vec<ButtonMappingDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ButtonMappingDto {
    pub button: u8,
    pub key: String,
    pub modifiers: Vec<String>,
}

pub fn decode_request(line: &str) -> Result<Request, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}

pub fn encode_request(request: &Request) -> String {
    serde_json::to_string(request).unwrap_or_else(|_| "{}".to_owned())
}

pub fn decode_response(line: &str) -> Result<Response, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}

pub fn encode_response(response: &Response) -> String {
    serde_json::to_string(response).unwrap_or_else(|_| {
        "{\"type\":\"error\",\"message\":\"unable to encode response\"}".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_roundtrip() {
        let cases: Vec<Request> = vec![
            Request::GetStatus,
            Request::SetEnabled { enabled: false },
            Request::SetProfile { name: "mmo".into() },
            Request::ListProfiles,
            Request::GetProfile { name: "mmo".into() },
            Request::SaveProfile {
                profile: ProfileDto {
                    name: "mmo".into(),
                    buttons: vec![ButtonMappingDto {
                        button: 3,
                        key: "KEY_1".into(),
                        modifiers: vec!["KEY_LEFTCTRL".into()],
                    }],
                },
            },
            Request::RenameProfile {
                from: "mmo".into(),
                to: "mmo2".into(),
            },
            Request::BeginCalibration,
            Request::CancelCalibration,
            Request::FinishCalibration,
            Request::Shutdown,
        ];
        for request in cases {
            let json = encode_request(&request);
            assert_eq!(decode_request(&json).unwrap(), request);
        }
    }

    #[test]
    fn requests_use_snake_case_tags() {
        assert_eq!(
            decode_request("{\"type\":\"set_profile\",\"name\":\"mmo\"}").unwrap(),
            Request::SetProfile { name: "mmo".into() }
        );
        assert_eq!(
            decode_request("{\"type\":\"set_enabled\",\"enabled\":true}").unwrap(),
            Request::SetEnabled { enabled: true }
        );
    }

    #[test]
    fn responses_roundtrip() {
        let status = Status {
            device_present: true,
            enabled: true,
            calibrated: false,
            profile: Some("default".into()),
            calibrating: true,
            current_button: Some(3),
            captured_count: 2,
            total_buttons: 12,
            recovering: false,
            access_hint: Some(AccessProblem::UinputPermissionDenied),
            error: None,
            error_at: None,
        };
        let response = Response::Status(status);
        let json = encode_response(&response);
        assert!(json.contains("\"captured_count\":2"));
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn recovering_defaults_to_false_for_older_daemons() {
        // Status payload without the recovering field (daemon built
        // before the re-grab feature): decode must not fail.
        let json = r#"{"type":"status","device_present":true,"enabled":true,"calibrated":true,"profile":"default","calibrating":false,"current_button":null,"captured_count":0,"total_buttons":12}"#;
        let decoded: Response = serde_json::from_str(json).unwrap();
        let Response::Status(status) = decoded else {
            panic!("expected status");
        };
        assert!(!status.recovering);
        assert_eq!(status.access_hint, None);
        assert_eq!(status.error, None);
    }

    #[test]
    fn access_hint_roundtrips_snake_case() {
        let response = Response::Status(Status {
            device_present: true,
            enabled: false,
            calibrated: true,
            profile: Some("default".into()),
            calibrating: false,
            current_button: None,
            captured_count: 0,
            total_buttons: 12,
            recovering: false,
            access_hint: Some(AccessProblem::UinputModuleMissing),
            error: None,
            error_at: None,
        });
        let json = encode_response(&response);
        assert!(json.contains("\"access_hint\":\"uinput_module_missing\""));
        assert_eq!(decode_response(&json).unwrap(), response);
    }

    #[test]
    fn profile_dto_uses_snake_case() {
        let json = serde_json::to_string(&ProfileDto {
            name: "mmo".into(),
            buttons: vec![ButtonMappingDto {
                button: 1,
                key: "KEY_F".into(),
                modifiers: vec![],
            }],
        })
        .unwrap();
        assert!(json.contains("\"button\":1"));
        assert!(json.contains("\"modifiers\":[]"));
    }

    #[test]
    fn invalid_request_yields_error_message() {
        assert!(decode_request("this is not json").is_err());
        assert!(decode_request("{\"type\":\"inconnu\"}").is_err());
    }
}
