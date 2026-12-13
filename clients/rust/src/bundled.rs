use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::{
    coercion_input_json, decode_coercion_report, AuditFailed, AuditReport, CoercionError,
    ResolvedCommands, StructuredParse,
};

// Rust 2021: foreign functions remain unsafe to call; the unsafe-extern
// block syntax itself requires Rust 1.82 or newer.
extern "C" {
    fn f2e_coerce_json(values_json: *const c_char) -> *mut c_char;
    fn f2e_coerce_json_from_file(
        config_path: *const c_char,
        values_json: *const c_char,
    ) -> *mut c_char;
    fn f2e_parse_json_argv(argv_json: *const c_char) -> *mut c_char;
    fn f2e_parse_json_argv_from_file(
        config_path: *const c_char,
        argv_json: *const c_char,
    ) -> *mut c_char;
    fn f2e_parse_process() -> *mut c_char;
    fn f2e_parse_process_from_file(config_path: *const c_char) -> *mut c_char;
    fn f2e_parse_structured_json_argv(argv_json: *const c_char) -> *mut c_char;
    fn f2e_parse_structured_json_argv_from_file(
        config_path: *const c_char,
        argv_json: *const c_char,
    ) -> *mut c_char;
    fn f2e_resolve_commands_json_argv(argv_json: *const c_char) -> *mut c_char;
    fn f2e_resolve_commands_json_argv_from_file(
        config_path: *const c_char,
        argv_json: *const c_char,
    ) -> *mut c_char;
    fn f2e_is_help_requested_json_argv(argv_json: *const c_char) -> i32;
    fn f2e_help_table_for_json_argv(
        command_name: *const c_char,
        argv_json: *const c_char,
        terminal_columns: i32,
    ) -> *mut c_char;
    fn f2e_help_table_for_json_argv_from_file(
        config_path: *const c_char,
        command_name: *const c_char,
        argv_json: *const c_char,
        terminal_columns: i32,
    ) -> *mut c_char;
    fn f2e_completion_script(shell: *const c_char, command_name: *const c_char) -> *mut c_char;
    fn f2e_completion_script_from_file(
        config_path: *const c_char,
        shell: *const c_char,
        command_name: *const c_char,
    ) -> *mut c_char;
    fn f2e_audit_config() -> *mut c_char;
    fn f2e_audit_config_from_file(config_path: *const c_char) -> *mut c_char;
    // Retained for the parity test that pins the report-based path to the
    // status code it replaced. Production code reads the report instead: the
    // status code cannot say why a config was rejected.
    #[cfg(test)]
    fn f2e_audit_config_status_from_file(config_path: *const c_char) -> i32;
    fn f2e_doctor_from_file(config_path: *const c_char) -> *mut c_char;
    fn f2e_doctor_status_from_file(config_path: *const c_char) -> i32;
    fn f2e_free(value: *mut c_char);
}

/// A statically linked flags2env parser.
///
/// This backend compiles the vendored C parser through the crate's build script,
/// so release binaries and minimal containers do not need an external
/// `libflags2env` shared library. Use [`crate::Flags2Env`] only when runtime
/// loading or an explicitly selected shared library is required.
#[derive(Debug, Default, Clone, Copy)]
pub struct BundledFlags2Env;

impl BundledFlags2Env {
    pub const fn new() -> Self {
        Self
    }

    pub fn parse(
        &self,
        argv: &[String],
        config_path: Option<&str>,
    ) -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
        let raw = call_json_argv(
            argv,
            config_path,
            f2e_parse_json_argv,
            f2e_parse_json_argv_from_file,
        )?
        .unwrap_or_else(|| "{}".to_string());
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn parse_process(
        &self,
        config_path: Option<&str>,
    ) -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
        let result = if let Some(config_path) = config_path {
            let config_path = CString::new(config_path)?;
            // SAFETY: the CString lives through the call and the C API returns
            // either NULL or a heap string released by f2e_free.
            unsafe { f2e_parse_process_from_file(config_path.as_ptr()) }
        } else {
            // SAFETY: the C API takes no arguments and returns an owned string.
            unsafe { f2e_parse_process() }
        };
        let raw = take_owned_string(result).unwrap_or_else(|| "{}".to_string());
        Ok(serde_json::from_str(&raw)?)
    }

    /// Returns true only when argv contains the exact `--help` token.
    ///
    /// This delegates to the same native parser authority used by the bundled
    /// CLI instead of making each Rust consumer implement its own help-token
    /// scanner.
    pub fn is_help_requested(&self, argv: &[String]) -> Result<bool, Box<dyn std::error::Error>> {
        let argv_json = CString::new(serde_json::to_string(argv)?)?;
        // SAFETY: argv_json is a valid NUL-terminated JSON array for the
        // duration of the call; the C API does not retain the pointer.
        Ok(unsafe { f2e_is_help_requested_json_argv(argv_json.as_ptr()) != 0 })
    }

    /// Renders the terminal-width-aware help table for the command scope
    /// selected by `argv`.
    ///
    /// Passing `terminal_columns <= 0` preserves the native auto-detection
    /// behavior. The returned string is owned Rust data; native allocation is
    /// released before this method returns.
    pub fn help_table_for_argv(
        &self,
        command_name: &str,
        argv: &[String],
        terminal_columns: i32,
        config_path: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let command_name = CString::new(command_name)?;
        let argv_json = CString::new(serde_json::to_string(argv)?)?;
        let result = if let Some(config_path) = config_path {
            let config_path = CString::new(config_path)?;
            // SAFETY: all CStrings live through the call and the returned heap
            // string is released by take_owned_string.
            unsafe {
                f2e_help_table_for_json_argv_from_file(
                    config_path.as_ptr(),
                    command_name.as_ptr(),
                    argv_json.as_ptr(),
                    terminal_columns,
                )
            }
        } else {
            // SAFETY: command_name and argv_json remain alive through the call;
            // the returned heap string is released by take_owned_string.
            unsafe {
                f2e_help_table_for_json_argv(
                    command_name.as_ptr(),
                    argv_json.as_ptr(),
                    terminal_columns,
                )
            }
        };
        take_owned_string(result)
            .ok_or_else(|| "flags2env could not render help; check the config path".into())
    }

    /// Generates a static shell-completion script from the same
    /// `.cli-flags.toml` authority used for parsing.
    pub fn completion_script(
        &self,
        shell: &str,
        command_name: &str,
        config_path: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let shell = CString::new(shell)?;
        let command_name = CString::new(command_name)?;
        let result = if let Some(config_path) = config_path {
            let config_path = CString::new(config_path)?;
            // SAFETY: all CStrings live through the call and the returned heap
            // string is released by take_owned_string.
            unsafe {
                f2e_completion_script_from_file(
                    config_path.as_ptr(),
                    shell.as_ptr(),
                    command_name.as_ptr(),
                )
            }
        } else {
            // SAFETY: shell and command_name remain alive through the call; the
            // returned heap string is released by take_owned_string.
            unsafe { f2e_completion_script(shell.as_ptr(), command_name.as_ptr()) }
        };
        take_owned_string(result)
            .ok_or_else(|| "flags2env could not generate completion script".into())
    }

    /// Coerce declared environment values according to `.cli-flags.toml` and
    /// deserialize the result into `T`.
    ///
    /// This is the self-contained equivalent of
    /// [`crate::Flags2Env::coerce`]. It accepts parsed flags, a merged
    /// environment/flags map, or any serializable object and reports all schema
    /// conversion failures through [`CoercionError::Validation`].
    pub fn coerce<T, V>(&self, values: &V, config_path: Option<&str>) -> Result<T, CoercionError>
    where
        T: DeserializeOwned,
        V: Serialize + ?Sized,
    {
        let values_json = coercion_input_json(values)?;
        let result = if let Some(config_path) = config_path {
            let config_path = CString::new(config_path)?;
            // SAFETY: both CStrings remain alive through the call and the C API
            // returns either NULL or a heap string released by f2e_free.
            unsafe { f2e_coerce_json_from_file(config_path.as_ptr(), values_json.as_ptr()) }
        } else {
            // SAFETY: values_json is a valid NUL-terminated JSON object.
            unsafe { f2e_coerce_json(values_json.as_ptr()) }
        };
        let raw = take_owned_string(result).ok_or(CoercionError::NativeUnavailable)?;
        decode_coercion_report(&raw)
    }

    pub fn parse_structured(
        &self,
        argv: &[String],
        config_path: Option<&str>,
    ) -> Result<StructuredParse, Box<dyn std::error::Error>> {
        let raw = call_json_argv(
            argv,
            config_path,
            f2e_parse_structured_json_argv,
            f2e_parse_structured_json_argv_from_file,
        )?
        .ok_or("flags2env could not parse argv; check the config path")?;
        let report: serde_json::Value = serde_json::from_str(&raw)?;
        Ok(StructuredParse {
            flags: json_string_map(report.get("flags")),
            provided_flags: required_json_string_map(
                report.get("providedFlags"),
                "bundled flags2env parser did not return argv-only overrides",
            )?,
            dotenv: json_string_map(report.get("dotenv")),
            dotenv_overrides: json_string_map(report.get("dotenvOverrides")),
            source_order: json_string_vec_map(report.get("sourceOrder")),
            command: report
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            subcommands: json_string_vec(report.get("subcommands")),
            extras: json_string_vec(report.get("extras")),
            unknown_options: json_string_vec(report.get("unknownOptions")),
            errors: json_string_vec(report.get("errors")),
        })
    }

    pub fn resolve_commands(
        &self,
        argv: &[String],
        config_path: Option<&str>,
    ) -> Result<ResolvedCommands, Box<dyn std::error::Error>> {
        let raw = call_json_argv(
            argv,
            config_path,
            f2e_resolve_commands_json_argv,
            f2e_resolve_commands_json_argv_from_file,
        )?
        .ok_or("flags2env could not resolve commands; check the config path")?;
        let report: serde_json::Value = serde_json::from_str(&raw)?;
        Ok(ResolvedCommands {
            path: json_string_vec(report.get("path")),
            label: report
                .get("label")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// Audits `.cli-flags.toml` and returns the findings whether or not it
    /// passed.
    ///
    /// Prefer this over [`Self::audit_config`] when the caller wants to render
    /// findings its own way. The native auditor already produces a reason for
    /// every rejection; this reads that report instead of the bare status code,
    /// so a rejected contract can say *which* table or key it tripped on.
    pub fn audit_report(
        &self,
        config_path: Option<&str>,
    ) -> Result<AuditReport, Box<dyn std::error::Error>> {
        let raw = if let Some(config_path) = config_path {
            let config_path = CString::new(config_path)?;
            // SAFETY: the CString is valid for the duration of the call; the
            // returned pointer is owned here and released by
            // `take_owned_string`.
            take_owned_string(unsafe { f2e_audit_config_from_file(config_path.as_ptr()) })
        } else {
            // SAFETY: the C API takes no arguments and returns an owned string.
            take_owned_string(unsafe { f2e_audit_config() })
        }
        // A NULL report means the auditor could not even allocate one. Fail
        // closed: never read "no report" as "nothing wrong".
        .ok_or("flags2env returned no config audit report")?;

        let report: serde_json::Value = serde_json::from_str(&raw)?;
        Ok(AuditReport {
            ok: report
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            errors: json_string_vec(report.get("errors")),
            warnings: json_string_vec(report.get("warnings")),
        })
    }

    /// `Ok(())` when `.cli-flags.toml` satisfies the contract.
    ///
    /// On rejection the error is an [`AuditFailed`] carrying the full
    /// [`AuditReport`], so `to_string()` names the offending construct — for
    /// example `unknown config table [mystery]` or
    /// `unknown key "ignore_prefixes" in [env]`. Callers that previously
    /// discarded this error (`map_err(|_| "audit failed")`) should propagate
    /// it: the reason is the difference between a one-line fix and a bisect.
    pub fn audit_config(
        &self,
        config_path: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let report = self.audit_report(config_path)?;
        if report.passed() {
            Ok(())
        } else {
            Err(Box::new(AuditFailed { report }))
        }
    }

    /// Diagnoses the `.env` files `config_path` reads: every file in
    /// `[env] files`, or `./.env` when that key is absent.
    ///
    /// Returns the JSON report as a string — the same
    /// `{"ok", "errorCount", "warningCount", "errors", "warnings"}` shape
    /// [`Self::audit_config`] produces — so a caller can print it, or parse it
    /// to render findings its own way. Values from the `.env` are never
    /// included, only key names and positions.
    pub fn doctor(&self, config_path: &str) -> Result<String, Box<dyn std::error::Error>> {
        let config_path = CString::new(config_path)?;
        // SAFETY: the CString is valid for the duration of the call; the
        // returned pointer is owned by the caller and released by
        // `take_owned_string`.
        let result = unsafe { f2e_doctor_from_file(config_path.as_ptr()) };
        take_owned_string(result)
            .ok_or_else(|| "flags2env could not run doctor; check the config path".into())
    }

    /// `Ok(())` when `doctor` found no error-level problem. Warnings —
    /// ambiguity, permissions — do not fail, matching the CLI's exit code, so
    /// this is usable as a build-script or test gate.
    pub fn doctor_status(&self, config_path: &str) -> Result<(), Box<dyn std::error::Error>> {
        let config_path = CString::new(config_path)?;
        // SAFETY: the CString is valid for the duration of the call.
        let status = unsafe { f2e_doctor_status_from_file(config_path.as_ptr()) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("flags2env doctor reported {status} error-level finding(s)").into())
        }
    }

    pub fn apply(
        &self,
        env_map: &mut HashMap<String, String>,
        argv: &[String],
    ) -> Result<(), Box<dyn std::error::Error>> {
        env_map.extend(self.parse(argv, None)?);
        Ok(())
    }

    pub fn apply_process(
        &self,
        env_map: &mut HashMap<String, String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        env_map.extend(self.parse_process(None)?);
        Ok(())
    }
}

fn call_json_argv(
    argv: &[String],
    config_path: Option<&str>,
    call: unsafe extern "C" fn(*const c_char) -> *mut c_char,
    call_from_file: unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let argv_json = CString::new(serde_json::to_string(argv)?)?;
    let result = if let Some(config_path) = config_path {
        let config_path = CString::new(config_path)?;
        // SAFETY: both CStrings remain alive through the call.
        unsafe { call_from_file(config_path.as_ptr(), argv_json.as_ptr()) }
    } else {
        // SAFETY: argv_json is a valid NUL-terminated JSON string.
        unsafe { call(argv_json.as_ptr()) }
    };
    Ok(take_owned_string(result))
}

fn take_owned_string(value: *mut c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: flags2env returns a NUL-terminated heap string and requires
    // f2e_free to release it exactly once.
    let text = unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned();
    unsafe { f2e_free(value) };
    Some(text)
}

fn json_string_vec(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn json_string_map(value: Option<&serde_json::Value>) -> HashMap<String, String> {
    value
        .and_then(serde_json::Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, item)| item.as_str().map(|text| (key.clone(), text.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn json_string_vec_map(value: Option<&serde_json::Value>) -> HashMap<String, Vec<String>> {
    value
        .and_then(|value| value.as_object())
        .map(|object| {
            object
                .iter()
                .map(|(key, item)| (key.clone(), json_string_vec(Some(item))))
                .collect()
        })
        .unwrap_or_default()
}

fn required_json_string_map(
    value: Option<&serde_json::Value>,
    error: &'static str,
) -> Result<HashMap<String, String>, &'static str> {
    value
        .and_then(serde_json::Value::as_object)
        .ok_or(error)?
        .iter()
        .map(|(key, item)| {
            item.as_str()
                .map(|text| (key.clone(), text.to_string()))
                .ok_or(error)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn config() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temporary directory");
        fs::write(
            dir.path().join(".cli-flags.toml"),
            r#"
[parse]
allow_unknown = false
unknown_options_env = "UNKNOWN_OPTIONS"
errors_env = "PARSE_ERRORS"

[flags.port]
env = "PORT"
aliases = ["port"]
type = "integer"
default = 3000
help = "TCP port for the app listener."

[flags.debug]
env = "DEBUG"
aliases = ["debug"]
type = "bool"
default = false
help = "Enable debug logging."

[flags.ratio]
env = "RATIO"
aliases = ["ratio"]
type = "double"
default = 1.5

[flags.items]
env = "ITEMS"
aliases = ["items"]
type = "array"

[flags.labels]
env = "LABELS"
aliases = ["labels"]
type = "map"

[commands.serve]
env = "COMMAND_SERVE"
help = "Run the server."

[commands.serve.flags.bind]
env = "BIND_ADDR"
aliases = ["bind"]
type = "string"
default = "127.0.0.1:8080"
help = "Server bind address."
"#,
        )
        .expect("write config");
        dir
    }

    #[allow(non_snake_case)]
    #[derive(Debug, serde::Deserialize, PartialEq)]
    struct GeneratedConfig {
        PORT: i64,
        DEBUG: bool,
        RATIO: f64,
        ITEMS: Option<Vec<serde_json::Value>>,
        LABELS: Option<HashMap<String, serde_json::Value>>,
        BIND_ADDR: Option<String>,
        COMMAND_SERVE: Option<bool>,
    }

    #[test]
    fn bundled_parser_applies_flags_and_scoped_defaults() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let argv = vec![
            "app".to_string(),
            "serve".to_string(),
            "--port=4100".to_string(),
        ];
        let parsed = BundledFlags2Env::new()
            .parse(&argv, path.to_str())
            .expect("parse flags");
        assert_eq!(parsed.get("PORT").map(String::as_str), Some("4100"));
        assert_eq!(
            parsed.get("BIND_ADDR").map(String::as_str),
            Some("127.0.0.1:8080")
        );
        assert_eq!(
            parsed.get("COMMAND_SERVE").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn bundled_ui_helpers_use_native_command_scope() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let parser = BundledFlags2Env::new();
        let help_argv = vec!["app".to_string(), "serve".to_string(), "--help".to_string()];
        let non_help_argv = vec!["app".to_string(), "--helpful".to_string()];

        assert!(parser
            .is_help_requested(&help_argv)
            .expect("detect exact help token"));
        assert!(!parser
            .is_help_requested(&non_help_argv)
            .expect("reject help prefix"));

        let help = parser
            .help_table_for_argv("app", &help_argv, 100, path.to_str())
            .expect("render scoped help");
        assert!(
            help.contains("--bind"),
            "scoped help omitted command flag: {help}"
        );
        assert!(
            help.contains("--port"),
            "scoped help omitted global flag: {help}"
        );

        let completion = parser
            .completion_script("bash", "app", path.to_str())
            .expect("generate bash completion");
        assert!(completion.contains("serve"), "completion omitted command");
        assert!(
            completion.contains("--port"),
            "completion omitted global flag"
        );
    }

    #[test]
    fn bundled_coerce_deserializes_generated_shape() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let argv = vec![
            "app".to_string(),
            "serve".to_string(),
            "--port=4100".to_string(),
            "--debug".to_string(),
            "--items=[1,\"two\"]".to_string(),
            "--labels={\"tier\":2}".to_string(),
        ];
        let parsed = BundledFlags2Env::new()
            .parse(&argv, path.to_str())
            .expect("parse flags");
        let coerced: GeneratedConfig = BundledFlags2Env::new()
            .coerce(&parsed, path.to_str())
            .expect("coerce parsed flags");

        assert_eq!(coerced.PORT, 4100);
        assert!(coerced.DEBUG);
        assert_eq!(coerced.RATIO, 1.5);
        assert_eq!(
            coerced.ITEMS,
            Some(vec![serde_json::json!(1), serde_json::json!("two")])
        );
        assert_eq!(
            coerced
                .LABELS
                .as_ref()
                .and_then(|labels| labels.get("tier")),
            Some(&serde_json::json!(2))
        );
        assert_eq!(coerced.BIND_ADDR.as_deref(), Some("127.0.0.1:8080"));
        assert_eq!(coerced.COMMAND_SERVE, Some(true));
    }

    #[test]
    fn bundled_coerce_accepts_typed_values_and_applies_defaults() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let values = serde_json::json!({
            "DEBUG": true,
            "ITEMS": [3, 4],
            "LABELS": {"tier": 2},
            "UNDECLARED": "ignored"
        });
        let coerced: GeneratedConfig = BundledFlags2Env::new()
            .coerce(&values, path.to_str())
            .expect("coerce typed values");

        assert_eq!(coerced.PORT, 3000);
        assert!(coerced.DEBUG);
        assert_eq!(coerced.RATIO, 1.5);
        assert_eq!(
            coerced.ITEMS,
            Some(vec![serde_json::json!(3), serde_json::json!(4)])
        );
        assert_eq!(coerced.BIND_ADDR, None);
        assert_eq!(coerced.COMMAND_SERVE, None);
    }

    #[test]
    fn bundled_provided_flags_preserve_environment_precedence() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let parser = BundledFlags2Env::new();

        let defaults_only = parser
            .parse_structured(&["app".to_string()], path.to_str())
            .expect("parse defaults");
        assert!(!defaults_only.provided_flags.contains_key("PORT"));
        let mut environment = HashMap::from([("PORT".to_string(), "9191".to_string())]);
        environment.extend(defaults_only.provided_flags);
        let from_environment: GeneratedConfig = parser
            .coerce(&environment, path.to_str())
            .expect("coerce environment");
        assert_eq!(from_environment.PORT, 9191);

        let explicit = parser
            .parse_structured(
                &["app".to_string(), "--port=4100".to_string()],
                path.to_str(),
            )
            .expect("parse override");
        environment.extend(explicit.provided_flags);
        let from_cli: GeneratedConfig = parser
            .coerce(&environment, path.to_str())
            .expect("coerce CLI override");
        assert_eq!(from_cli.PORT, 4100);
    }

    #[test]
    fn bundled_coerce_returns_all_schema_validation_errors() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let values = serde_json::json!({
            "PORT": "not-an-integer",
            "DEBUG": "maybe",
            "ITEMS": "{}",
            "COMMAND_SERVE": "yes"
        });
        let error = BundledFlags2Env::new()
            .coerce::<GeneratedConfig, _>(&values, path.to_str())
            .expect_err("invalid values must fail");
        let messages = error
            .validation_errors()
            .expect("schema validation error messages");

        assert_eq!(messages.len(), 4);
        for key in ["PORT", "DEBUG", "ITEMS", "COMMAND_SERVE"] {
            assert!(
                messages.iter().any(|message| message.contains(key)),
                "missing validation message for {key}: {messages:?}"
            );
        }
    }

    #[test]
    fn bundled_coerce_reports_requested_type_mismatch() {
        #[allow(dead_code, non_snake_case)]
        #[derive(Debug, serde::Deserialize)]
        struct WrongConfig {
            PORT: bool,
        }

        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let error = BundledFlags2Env::new()
            .coerce::<WrongConfig, _>(&serde_json::json!({}), path.to_str())
            .expect_err("wrong Rust type must fail");

        assert!(matches!(error, CoercionError::Deserialize(_)));
    }

    #[test]
    fn bundled_parser_reports_unknown_options_structurally() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        let argv = vec!["app".to_string(), "--not-declared".to_string()];
        let parsed = BundledFlags2Env::new()
            .parse_structured(&argv, path.to_str())
            .expect("structured parse");
        assert_eq!(parsed.unknown_options, ["--not-declared"]);
    }

    #[test]
    fn bundled_parser_audits_explicit_config() {
        let dir = config();
        let path = dir.path().join(".cli-flags.toml");
        BundledFlags2Env::new()
            .audit_config(path.to_str())
            .expect("valid config");
    }
}

#[cfg(test)]
mod audit_diagnostics_tests {
    use super::*;
    use std::io::Write;

    fn audit(contract: &str) -> (AuditReport, i32) {
        let mut file = tempfile::NamedTempFile::new().expect("temp contract");
        file.write_all(contract.as_bytes()).expect("write contract");
        let path = file.path().to_str().expect("utf-8 path");
        let report = BundledFlags2Env::new()
            .audit_report(Some(path))
            .expect("audit report");
        let c_path = CString::new(path).expect("nul-free path");
        // SAFETY: the CString outlives the call.
        let status = unsafe { f2e_audit_config_status_from_file(c_path.as_ptr()) };
        (report, status)
    }

    /// The report-based path must agree with the bare status code it replaced,
    /// in both directions, or this crate would start or refuse the wrong
    /// configs.
    fn assert_report_matches_status(contract: &str) -> AuditReport {
        let (report, status) = audit(contract);
        assert_eq!(
            report.passed(),
            status == 0,
            "report.passed()={} disagrees with f2e_audit_config_status_from_file()={status}",
            report.passed()
        );
        report
    }

    const MINIMAL: &str = r#"
[flags.bind]
env = "APP_BIND"
aliases = ["bind"]
type = "string"
"#;

    #[test]
    fn a_conformant_contract_passes_and_agrees_with_the_status_code() {
        let report = assert_report_matches_status(MINIMAL);
        assert!(report.passed());
        assert!(report.errors.is_empty());
    }

    /// Regression: `shared-auth/shared-auth-api-server.rs` ships this `[env]`
    /// key. Before this change the rejection surfaced only as
    /// "audit failed with status 1", which read like an unrelated bug in each
    /// of the repos that carried it.
    #[test]
    fn an_unknown_env_key_names_itself() {
        let report = assert_report_matches_status(&format!(
            "[env]\nload = false\nignore_prefixes = [\"AUTH_SUPABASE_\"]\n{MINIMAL}"
        ));
        assert!(!report.passed());
        assert_eq!(
            report.errors,
            vec!["unknown key \"ignore_prefixes\" in [env]".to_owned()]
        );
    }

    /// Regression: an unknown table must remain actionable after `[identity]`
    /// became supported code-generation metadata. `[mystery]` is deliberately
    /// absent from the authored TypeSpec and JSON Schema authorities.

    #[test]
    fn an_unknown_table_names_itself() {
        let report = assert_report_matches_status(&format!("[mystery]\nname = \"svc\"\n{MINIMAL}"));
        assert!(!report.passed());
        assert_eq!(
            report.errors,
            vec!["unknown config table [mystery]".to_owned()]
        );
    }

    /// The whole point of the change: the error a caller propagates carries the
    /// reason, not a status code.
    #[test]
    fn audit_config_error_carries_the_reason() {
        let mut file = tempfile::NamedTempFile::new().expect("temp contract");
        file.write_all(format!("[mystery]\nname = \"svc\"\n{MINIMAL}").as_bytes())
            .expect("write contract");
        let error = BundledFlags2Env::new()
            .audit_config(Some(file.path().to_str().expect("utf-8 path")))
            .expect_err("rejected contract");

        let rendered = error.to_string();
        assert!(
            rendered.contains("unknown config table [mystery]"),
            "error did not name the offending table: {rendered}"
        );
        assert!(
            !rendered.contains("status 1"),
            "error still reports a bare status code: {rendered}"
        );

        let failure = error
            .downcast_ref::<AuditFailed>()
            .expect("AuditFailed is recoverable from the boxed error");
        assert_eq!(
            failure.report.errors,
            vec!["unknown config table [mystery]".to_owned()]
        );
    }

    /// An unknown table is reported by NAME, so nothing under it is echoed.
    /// This is the shape most findings have.
    #[test]
    fn an_unknown_table_is_reported_without_its_contents() {
        let report = assert_report_matches_status(&format!(
            "[mystery]\nname = \"do-not-echo-this-value\"\n{MINIMAL}"
        ));
        assert!(!report.passed());
        assert!(
            !report.error_summary().contains("do-not-echo-this-value"),
            "audit reflected a config value: {}",
            report.error_summary()
        );
    }

    /// The finding families that DO reproduce an operand, and the redaction
    /// that keeps them out of a log.
    ///
    /// The previous version of this test asserted "findings never reflect
    /// values" using an unknown TABLE, which structurally cannot contain a
    /// value — it passed for the wrong reason. These cases were verified
    /// against the native auditor: it really does quote the `default` value
    /// and the config path.
    #[test]
    fn a_default_value_is_echoed_raw_but_never_by_the_error_a_caller_renders() {
        const SECRET: &str = "postgres://user:SUPER_SECRET@db/app";
        let report = assert_report_matches_status(&format!(
            "[flags.port]\nenv = \"APP_PORT\"\naliases = [\"port\"]\ntype = \"int\"\ndefault = \"{SECRET}\"\n"
        ));
        assert!(!report.passed());
        // The auditor's raw text really does carry it.
        assert!(
            report.error_summary().contains(SECRET),
            "premise changed, the auditor no longer quotes the default: {}",
            report.error_summary()
        );
        // The redacted form does not, and still names the construct.
        let redacted = report.redacted_error_summary();
        assert!(
            !redacted.contains(SECRET),
            "the redacted summary echoed the default: {redacted}"
        );
        assert!(
            redacted.contains("flags.port default \"<redacted-value>\" is not a valid integer"),
            "redaction lost the diagnostic: {redacted}"
        );
        // And that is what a caller doing `format!("{error}")` gets.
        let rendered = AuditFailed { report }.to_string();
        assert!(
            !rendered.contains(SECRET),
            "the boxed error echoed the default: {rendered}"
        );
    }

    /// `could not read config "<path>"` reproduces the path, which for a
    /// consumer honouring a `*_FLAGS_CONFIG` override is environment-supplied.
    #[test]
    fn an_unreadable_config_path_is_never_echoed_by_the_rendered_error() {
        const PATH: &str = "/nonexistent/ORES_ADMIN_API_FLAGS_CONFIG-attacker-controlled.toml";
        let report = BundledFlags2Env::new()
            .audit_report(Some(PATH))
            .expect("the auditor reports unreadable configs rather than failing");
        assert!(!report.passed(), "a missing config must not pass");
        assert!(
            report.error_summary().contains(PATH),
            "premise changed, the auditor no longer quotes the path: {}",
            report.error_summary()
        );
        let rendered = AuditFailed { report }.to_string();
        assert!(
            !rendered.contains(PATH),
            "the rendered error echoed the config path: {rendered}"
        );
        assert!(
            rendered.contains("<redacted-path>"),
            "redaction marker missing: {rendered}"
        );
    }

    /// Redaction must not eat the structural names that make the rejection
    /// actionable -- that was the whole point of reading the report.
    #[test]
    fn redaction_keeps_the_key_and_table_names() {
        let report = assert_report_matches_status(&format!(
            "[env]\nload = false\nignore_prefixes = [\"AUTH_SUPABASE_\"]\n{MINIMAL}"
        ));
        assert_eq!(
            report.redacted_error_summary(),
            "unknown key \"ignore_prefixes\" in [env]"
        );
        let report = assert_report_matches_status(&format!("[mystery]\nname = \"svc\"\n{MINIMAL}"));
        assert_eq!(
            report.redacted_error_summary(),
            "unknown config table [mystery]"
        );
    }

    /// A NULL or unparseable report must fail closed, never read as a pass.
    #[test]
    fn a_missing_or_garbage_report_never_reads_as_a_pass() {
        // Shapes the FFI boundary can hand back. `ok` absent, `ok` of the
        // wrong type, and an empty object all have to come out as "not
        // passed".
        for raw in [
            "{}",
            "{\"ok\":\"yes\"}",
            "{\"errors\":[]}",
            "{\"ok\":false}",
        ] {
            let value: serde_json::Value = serde_json::from_str(raw).expect("test fixture");
            let report = AuditReport {
                ok: value
                    .get("ok")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                errors: json_string_vec(value.get("errors")),
                warnings: json_string_vec(value.get("warnings")),
            };
            assert!(!report.passed(), "{raw} was read as a pass");
        }
        // Non-JSON text is rejected before it can become a report at all.
        assert!(serde_json::from_str::<serde_json::Value>("not json").is_err());
    }
}
