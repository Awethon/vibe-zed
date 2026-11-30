use std::{
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use collections::HashMap;
use dap::{
    StartDebuggingRequestArguments,
    adapters::{
        DapDelegate, DebugAdapter, DebugAdapterBinary, DebugAdapterName, DebugTaskDefinition,
        TcpArguments,
    },
};
use gpui::{AsyncApp, SharedString};
use language::LanguageName;
use serde_json::{Map, Value, json};
use task::{DebugRequest, DebugScenario, ZedDebugConfig};
use url::Url;

const METALS_LANGUAGE_SERVER_NAME: &str = "metals";
const DEBUG_ADAPTER_START_COMMAND: &str = "debug-adapter-start";
const DEFAULT_LAUNCH_RUN_TYPE: &str = "runOrTestFile";
const RUN_CLOSEST: &str = "runClosest";
const DEFAULT_ATTACH_HOST_NAME: &str = "localhost";
const DEFAULT_ATTACH_PORT: u16 = 5005;

static METALS_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("metals_schema.json")).expect("valid Metals debug schema")
});

#[derive(Default, Debug)]
pub(crate) struct MetalsDebugAdapter;

impl MetalsDebugAdapter {
    const ADAPTER_NAME: &'static str = "Metals";
}

fn absolute_path(path: &str, base: &Path) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn file_uri(path: &str, worktree_root: &Path) -> Result<String> {
    if path.starts_with("file://") {
        return Ok(path.to_owned());
    }
    let path = absolute_path(path, worktree_root);
    Url::from_file_path(&path)
        .map(String::from)
        .map_err(|()| anyhow::anyhow!("cannot turn {path:?} into a file URI"))
}

fn one_based_coordinate(config: &Map<String, Value>, name: &str) -> Result<Option<u64>> {
    let Some(value) = config.get(name) else {
        return Ok(None);
    };
    let one_based = match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
    .with_context(|| format!("`{name}` must be a number, for example \"$ZED_ROW\""))?;
    let zero_based = one_based
        .checked_sub(1)
        .with_context(|| format!("`{name}` is 1-based, so it must be at least 1"))?;
    Ok(Some(zero_based))
}

fn metals_launch_arguments(
    mut config: Map<String, Value>,
    worktree_root: &Path,
) -> Result<Map<String, Value>> {
    let Some(path) = config.get("path").and_then(Value::as_str) else {
        if config.contains_key("mainClass")
            || config.contains_key("testClass")
            || config.contains_key("targets")
        {
            return Ok(config);
        }
        bail!("a Metals launch configuration needs `path`, `mainClass` or `testClass`");
    };
    let uri = file_uri(path, worktree_root)?;
    config.insert("path".into(), uri.into());
    config
        .entry("runType")
        .or_insert_with(|| DEFAULT_LAUNCH_RUN_TYPE.into());

    let row = one_based_coordinate(&config, "row")?;
    let column = one_based_coordinate(&config, "column")?;
    config.remove("row");
    config.remove("column");
    if let Some(line) = row {
        config.insert(
            "position".into(),
            json!({ "line": line, "character": column.unwrap_or(0) }),
        );
    }

    if config.get("runType").and_then(Value::as_str) == Some(RUN_CLOSEST)
        && !config.contains_key("position")
    {
        bail!(
            "runType \"{RUN_CLOSEST}\" needs the cursor position: set \"row\": \"$ZED_ROW\" and optionally \"column\": \"$ZED_COLUMN\""
        );
    }
    Ok(config)
}

fn metals_attach_arguments(mut config: Map<String, Value>) -> Map<String, Value> {
    config
        .entry("hostName")
        .or_insert_with(|| DEFAULT_ATTACH_HOST_NAME.into());
    config
        .entry("port")
        .or_insert_with(|| DEFAULT_ATTACH_PORT.into());
    config
}

fn debug_server_address(response: &Value) -> Result<(IpAddr, u16)> {
    let uri = response
        .get("uri")
        .and_then(Value::as_str)
        .with_context(|| format!("Metals did not return a debug server URI: {response}"))?;
    let uri = Url::parse(uri).with_context(|| format!("parsing the debug server URI {uri}"))?;
    let port = uri
        .port()
        .with_context(|| format!("the debug server URI {uri} has no port"))?;
    let host = uri
        .host_str()
        .and_then(|host| host.parse::<IpAddr>().ok())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    Ok((host, port))
}

#[async_trait(?Send)]
impl DebugAdapter for MetalsDebugAdapter {
    fn name(&self) -> DebugAdapterName {
        DebugAdapterName(Self::ADAPTER_NAME.into())
    }

    fn adapter_language_name(&self) -> Option<LanguageName> {
        Some(SharedString::new_static("Scala").into())
    }

    fn dap_schema(&self) -> Value {
        METALS_SCHEMA.clone()
    }

    async fn config_from_zed_format(&self, zed_scenario: ZedDebugConfig) -> Result<DebugScenario> {
        let config = match &zed_scenario.request {
            DebugRequest::Launch(launch) => {
                let path = match &launch.cwd {
                    Some(cwd) => absolute_path(&launch.program, cwd)
                        .to_string_lossy()
                        .into_owned(),
                    None => launch.program.clone(),
                };
                let mut config = json!({ "request": "launch", "path": path });
                if !launch.args.is_empty() {
                    config["args"] = json!(launch.args);
                }
                if !launch.env.is_empty() {
                    config["env"] = launch.env_json();
                }
                config
            }
            DebugRequest::Attach(_) => bail!(
                "Metals cannot attach to a process by its id. Add a debug configuration with \"request\": \"attach\" and the debug port instead"
            ),
        };
        Ok(DebugScenario {
            adapter: zed_scenario.adapter,
            label: zed_scenario.label,
            build: None,
            config,
            tcp_connection: None,
        })
    }

    async fn get_binary(
        &self,
        delegate: &Arc<dyn DapDelegate>,
        task_definition: &DebugTaskDefinition,
        _: Option<PathBuf>,
        _: Option<Vec<String>>,
        _: Option<HashMap<String, String>>,
        _: &mut AsyncApp,
    ) -> Result<DebugAdapterBinary> {
        let request = self.request_kind(&task_definition.config).await?;
        let config = task_definition
            .config
            .as_object()
            .cloned()
            .context("the Metals debug configuration must be a JSON object")?;
        let worktree_root = delegate.worktree_root_path();
        let arguments = match request {
            dap::StartDebuggingRequestArgumentsRequest::Launch => {
                metals_launch_arguments(config, worktree_root)?
            }
            dap::StartDebuggingRequestArgumentsRequest::Attach => metals_attach_arguments(config),
        };
        let arguments = Value::Object(arguments);

        let response = delegate
            .execute_language_server_command(
                METALS_LANGUAGE_SERVER_NAME,
                DEBUG_ADAPTER_START_COMMAND.to_owned(),
                vec![arguments.clone()],
            )
            .await
            .context(
                "starting the Metals debug server; open a Scala file first so that Metals runs",
            )?
            .context("Metals returned no debug server address")?;
        let (host, port) = debug_server_address(&response)?;

        Ok(DebugAdapterBinary {
            command: None,
            arguments: Vec::new(),
            envs: HashMap::default(),
            cwd: Some(worktree_root.to_path_buf()),
            connection: Some(TcpArguments {
                host,
                port,
                timeout: None,
                stdio_proxy: None,
            }),
            request_args: StartDebuggingRequestArguments {
                configuration: arguments,
                request,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(config: Value) -> Result<Value> {
        metals_launch_arguments(config.as_object().cloned().unwrap(), Path::new("/project"))
            .map(Value::Object)
    }

    #[test]
    fn launch_with_path_gets_uri_default_run_type_and_position() {
        let arguments = launch(json!({
            "request": "launch",
            "path": "src/test/scala/FooTest.scala",
            "runType": "runClosest",
            "row": "10",
            "column": 5,
            "noDebug": true,
        }))
        .unwrap();
        assert_eq!(
            arguments,
            json!({
                "request": "launch",
                "path": "file:///project/src/test/scala/FooTest.scala",
                "runType": "runClosest",
                "position": { "line": 9, "character": 4 },
                "noDebug": true,
            })
        );

        let arguments = launch(json!({ "request": "launch", "path": "/abs/Main.scala" })).unwrap();
        assert_eq!(arguments["runType"], json!(DEFAULT_LAUNCH_RUN_TYPE));
        assert_eq!(arguments["path"], json!("file:///abs/Main.scala"));
    }

    #[test]
    fn run_closest_without_row_is_rejected() {
        assert!(
            launch(json!({ "request": "launch", "path": "A.scala", "runType": "runClosest" }))
                .is_err()
        );
        assert!(launch(json!({ "request": "launch", "path": "A.scala", "row": "0" })).is_err());
        assert!(launch(json!({ "request": "launch" })).is_err());
    }

    #[test]
    fn attach_gets_default_host_and_port() {
        let arguments =
            metals_attach_arguments(json!({ "request": "attach" }).as_object().cloned().unwrap());
        assert_eq!(
            Value::Object(arguments),
            json!({ "request": "attach", "hostName": "localhost", "port": 5005 })
        );
    }

    #[test]
    fn debug_server_address_reads_metals_response() {
        let (host, port) =
            debug_server_address(&json!({ "name": "x", "uri": "tcp://127.0.0.1:54321" })).unwrap();
        assert_eq!(host, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(port, 54321);
    }
}
