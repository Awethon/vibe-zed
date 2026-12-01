use anyhow::{Context as _, Result};
use async_trait::async_trait;
use futures::{AsyncReadExt as _, io::BufReader};
use gpui::{App, AsyncApp};
use language::{ClientCommand, Language, LspAdapter, LspAdapterDelegate, LspInstaller, Toolchain};
use lsp::{LanguageServerBinary, LanguageServerName, Uri};
use project::{ContextProviderWithTasks, lsp_store::language_server_settings};
use serde_json::{Value, json};
use settings::SemanticTokenRules;
use smol::fs;
use std::{
    ffi::OsString,
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
};
use task::{DebugScenario, TaskTemplate, TaskTemplates, VariableName};
use util::{ResultExt, merge_json_value_into, paths::PathStyle};

const METALS_VERSION: &str = "2.0.0-RC1";
const METALS_MAIN_CLASS: &str = "scala.meta.metals.Main";
const METALS_REQUIRED_VM_OPTIONS_ENTRY: &str = "META-INF/metals-required-vm-options.txt";
const METALS_DEBUG_ADAPTER_NAME: &str = "Metals";
const METALS_RUN_SESSION_COMMAND: &str = "metals-run-session-start";
const METALS_DEBUG_SESSION_COMMAND: &str = "metals-debug-session-start";
const METALS_DEFAULT_VM_OPTIONS: [&str; 3] = ["-Xss4m", "-Xms100m", "-Dmetals.http=on"];

pub(super) fn semantic_token_rules() -> SemanticTokenRules {
    let content = grammars::get_file("scala/semantic_token_rules.json")
        .expect("missing scala/semantic_token_rules.json");
    let json = std::str::from_utf8(&content.data).expect("invalid utf-8 in semantic_token_rules");
    settings::parse_json_with_comments::<SemanticTokenRules>(json)
        .expect("failed to parse scala semantic_token_rules.json")
}

pub(super) fn scala_task_context() -> ContextProviderWithTasks {
    let sbt_task = |label: &str, sbt_arguments: &str, tags: &[&str]| TaskTemplate {
        label: label.to_owned(),
        command: "sbt".to_owned(),
        args: vec!["--client".to_owned(), sbt_arguments.to_owned()],
        reveal: task::RevealStrategy::NoFocus,
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        ..TaskTemplate::default()
    };
    let test_only = format!("testOnly *{}", VariableName::Stem.template_value());
    ContextProviderWithTasks::new(TaskTemplates(vec![
        sbt_task("sbt clean", "clean", &[]),
        sbt_task("sbt compile", "compile", &[]),
        sbt_task("sbt test", "test", &[]),
        sbt_task(&format!("sbt {test_only}"), &test_only, &["scala-test"]),
        sbt_task("sbt run", "run", &["scala-main"]),
    ]))
}

pub struct MetalsLspAdapter;

impl MetalsLspAdapter {
    pub const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("metals");
}

struct MetalsInstallation {
    vm_options: Vec<String>,
    classpath: Vec<PathBuf>,
}

impl MetalsInstallation {
    fn vm_options_file(container_dir: &Path, version: &str) -> PathBuf {
        container_dir.join(format!("metals-{version}.vmoptions"))
    }

    fn classpath_file(container_dir: &Path, version: &str) -> PathBuf {
        container_dir.join(format!("metals-{version}.classpath"))
    }

    async fn load(container_dir: &Path, version: &str) -> Option<Self> {
        let vm_options = fs::read_to_string(Self::vm_options_file(container_dir, version))
            .await
            .ok()?;
        let classpath = fs::read_to_string(Self::classpath_file(container_dir, version))
            .await
            .ok()?;
        let classpath = classpath
            .lines()
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        for jar in &classpath {
            if !fs::metadata(jar)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                return None;
            }
        }
        Some(Self {
            vm_options: vm_options
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
            classpath,
        })
    }

    async fn store(&self, container_dir: &Path, version: &str) -> Result<()> {
        fs::create_dir_all(container_dir).await?;
        fs::write(
            Self::vm_options_file(container_dir, version),
            self.vm_options.join("\n"),
        )
        .await?;
        let classpath = self
            .classpath
            .iter()
            .map(|jar| jar.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(Self::classpath_file(container_dir, version), classpath).await?;
        Ok(())
    }

    fn arguments(&self) -> Result<Vec<OsString>> {
        let classpath =
            std::env::join_paths(&self.classpath).context("joining the Metals classpath")?;
        let mut arguments = METALS_DEFAULT_VM_OPTIONS
            .iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        arguments.extend(self.vm_options.iter().map(OsString::from));
        arguments.push("-cp".into());
        arguments.push(classpath);
        arguments.push(METALS_MAIN_CLASS.into());
        Ok(arguments)
    }
}

async fn find_java(delegate: &dyn LspAdapterDelegate) -> Option<PathBuf> {
    let shell_env = delegate.shell_env().await;
    if let Some(java_home) = shell_env.get("JAVA_HOME") {
        let java =
            Path::new(java_home)
                .join("bin")
                .join(if cfg!(windows) { "java.exe" } else { "java" });
        if fs::metadata(&java)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            return Some(java);
        }
    }
    delegate.which("java".as_ref()).await
}

async fn find_coursier(delegate: &dyn LspAdapterDelegate) -> Option<PathBuf> {
    if let Some(coursier) = delegate.which("cs".as_ref()).await {
        return Some(coursier);
    }
    delegate.which("coursier".as_ref()).await
}

async fn metals_binary(
    installation: &MetalsInstallation,
    delegate: &dyn LspAdapterDelegate,
) -> Result<LanguageServerBinary> {
    let java = find_java(delegate)
        .await
        .context("Metals needs Java 17 or newer: set JAVA_HOME or put `java` on PATH")?;
    Ok(LanguageServerBinary {
        path: java,
        arguments: installation.arguments()?,
        env: Some(delegate.shell_env().await),
    })
}

async fn read_required_vm_options(metals_jar: &Path) -> Result<Vec<String>> {
    let file = fs::File::open(metals_jar)
        .await
        .with_context(|| format!("opening {metals_jar:?}"))?;
    let mut reader = async_zip::base::read::seek::ZipFileReader::new(BufReader::new(file))
        .await
        .with_context(|| format!("reading {metals_jar:?} as a zip archive"))?;
    let Some(index) = reader.file().entries().iter().position(|entry| {
        entry
            .filename()
            .as_str()
            .is_ok_and(|name| name == METALS_REQUIRED_VM_OPTIONS_ENTRY)
    }) else {
        return Ok(Vec::new());
    };
    let mut contents = String::new();
    reader
        .reader_with_entry(index)
        .await?
        .read_to_string(&mut contents)
        .await?;
    Ok(contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

async fn install_metals(
    version: &str,
    container_dir: &Path,
    delegate: &dyn LspAdapterDelegate,
) -> Result<MetalsInstallation> {
    let coursier = find_coursier(delegate).await.context(
        "Metals is installed with Coursier, but neither `cs` nor `coursier` is on PATH. Install it from https://get-coursier.io",
    )?;
    let dependency = format!("org.scalameta:metals_2.13:{version}");
    let output = util::command::new_command(&coursier)
        .args(["fetch", dependency.as_str()])
        .envs(delegate.shell_env().await)
        .output()
        .await
        .with_context(|| format!("running {coursier:?} fetch {dependency}"))?;
    anyhow::ensure!(
        output.status.success(),
        "`cs fetch {dependency}` failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let classpath = String::from_utf8(output.stdout)
        .context("reading the classpath printed by Coursier")?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let metals_jar_name = format!("metals_2.13-{version}.jar");
    let metals_jar = classpath
        .iter()
        .find(|jar| {
            jar.file_name()
                .is_some_and(|name| name.to_string_lossy() == metals_jar_name)
        })
        .with_context(|| format!("Coursier did not return {metals_jar_name}"))?;
    let installation = MetalsInstallation {
        vm_options: read_required_vm_options(metals_jar).await?,
        classpath,
    };
    installation.store(container_dir, version).await?;
    Ok(installation)
}

async fn latest_installed_version(container_dir: &Path) -> Option<String> {
    let mut entries = fs::read_dir(container_dir).await.ok()?;
    let mut latest = None;
    while let Some(entry) = futures::StreamExt::next(&mut entries).await {
        let name = entry.ok()?.file_name().to_string_lossy().into_owned();
        if let Some(version) = name
            .strip_prefix("metals-")
            .and_then(|name| name.strip_suffix(".classpath"))
        {
            latest = Some(version.to_owned());
        }
    }
    latest
}

impl LspInstaller for MetalsLspAdapter {
    type BinaryVersion = String;

    async fn fetch_latest_server_version(
        &self,
        _: &Arc<dyn LspAdapterDelegate>,
        _: bool,
        _: &mut AsyncApp,
    ) -> Result<String> {
        Ok(METALS_VERSION.to_owned())
    }

    async fn check_if_user_installed(
        &self,
        _: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        None
    }

    fn check_if_version_installed(
        &self,
        version: &String,
        container_dir: &PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Option<LanguageServerBinary>> + use<> {
        let version = version.clone();
        let container_dir = container_dir.clone();
        let delegate = delegate.clone();
        async move {
            let installation = MetalsInstallation::load(&container_dir, &version).await?;
            metals_binary(&installation, delegate.as_ref())
                .await
                .log_err()
        }
    }

    fn fetch_server_binary(
        &self,
        version: String,
        container_dir: PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Result<LanguageServerBinary>> + use<> {
        let delegate = delegate.clone();
        async move {
            let installation = install_metals(&version, &container_dir, delegate.as_ref()).await?;
            metals_binary(&installation, delegate.as_ref()).await
        }
    }

    async fn cached_server_binary(
        &self,
        container_dir: PathBuf,
        delegate: &dyn LspAdapterDelegate,
    ) -> Option<LanguageServerBinary> {
        let version = latest_installed_version(&container_dir).await?;
        let installation = MetalsInstallation::load(&container_dir, &version).await?;
        metals_binary(&installation, delegate).await.log_err()
    }
}

fn debug_session_label(params: &Value) -> String {
    let data = params.get("data");
    let class_name = data
        .and_then(|data| data.get("class").or_else(|| data.get("className")))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            let suites = data?.get("suites")?.as_array()?;
            let names = suites
                .iter()
                .filter_map(|suite| suite.get("className")?.as_str())
                .collect::<Vec<_>>();
            (!names.is_empty()).then(|| names.join(", "))
        })
        .or_else(|| {
            let classes = data?.as_array()?;
            let names = classes.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            (!names.is_empty()).then(|| names.join(", "))
        });
    class_name.unwrap_or_else(|| "Scala".to_owned())
}

fn metals_session_scenario(command_name: &str, arguments: &[Value]) -> Option<DebugScenario> {
    let no_debug = match command_name {
        METALS_RUN_SESSION_COMMAND => true,
        METALS_DEBUG_SESSION_COMMAND => false,
        _ => return None,
    };
    let mut config = arguments.first()?.as_object()?.clone();
    config.insert("request".into(), "launch".into());
    config.insert("noDebug".into(), no_debug.into());
    let verb = if no_debug { "Run" } else { "Debug" };
    let label = format!(
        "{verb} {}",
        debug_session_label(&Value::Object(config.clone()))
    );
    Some(DebugScenario {
        adapter: METALS_DEBUG_ADAPTER_NAME.into(),
        label: label.into(),
        build: None,
        config: Value::Object(config),
        tcp_connection: None,
    })
}

fn scala_code_label(prefix: &str, name: &str, language: &Arc<Language>) -> language::CodeLabel {
    let code = format!("{prefix}{name}");
    let display_range = prefix.len()..code.len();
    language::CodeLabel::new(
        name.to_owned(),
        0..name.len(),
        language
            .highlight_text(code.as_str(), display_range)
            .collect(),
    )
}

#[async_trait(?Send)]
impl LspAdapter for MetalsLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    fn prepare_initialize_params(
        &self,
        mut original: lsp::InitializeParams,
        _: &App,
    ) -> Result<lsp::InitializeParams> {
        if let Some(workspace) = original.capabilities.workspace.as_mut() {
            if let Some(code_lens) = workspace.code_lens.as_mut() {
                code_lens.refresh_support = Some(false);
            }
            if let Some(semantic_tokens) = workspace.semantic_tokens.as_mut() {
                semantic_tokens.refresh_support = Some(false);
            }
        }
        Ok(original)
    }

    async fn initialization_options(
        self: Arc<Self>,
        _: &Arc<dyn LspAdapterDelegate>,
        _: &mut AsyncApp,
    ) -> Result<Option<Value>> {
        Ok(Some(json!({
            "statusBarProvider": "on",
            "bspStatusBarProvider": "on",
            "moduleStatusBarProvider": "on",
            "didFocusProvider": true,
            "debuggingProvider": true,
            "executeClientCommandProvider": true,
            "icons": "vscode",
        })))
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: Option<Uri>,
        cx: &mut AsyncApp,
    ) -> Result<Value> {
        let settings = cx
            .update(|cx| {
                language_server_settings(delegate.as_ref(), &Self::SERVER_NAME, cx)
                    .and_then(|settings| settings.settings.clone())
            })
            .unwrap_or_else(|| json!({}));
        let mut metals = json!({ "superMethodLensesEnabled": true });
        merge_json_value_into(settings, &mut metals);
        Ok(json!({ "metals": metals }))
    }

    fn client_command(
        &self,
        command_name: &str,
        arguments: &[Value],
        _: PathStyle,
    ) -> Option<ClientCommand> {
        metals_session_scenario(command_name, arguments).map(ClientCommand::StartDebugSession)
    }

    async fn label_for_completion(
        &self,
        completion: &lsp::CompletionItem,
        language: &Arc<Language>,
    ) -> Option<language::CodeLabel> {
        let prefix = match completion.kind? {
            lsp::CompletionItemKind::METHOD | lsp::CompletionItemKind::FUNCTION => "def ",
            lsp::CompletionItemKind::CONSTRUCTOR
            | lsp::CompletionItemKind::CLASS
            | lsp::CompletionItemKind::INTERFACE
            | lsp::CompletionItemKind::MODULE => "class ",
            lsp::CompletionItemKind::VARIABLE => "var ",
            lsp::CompletionItemKind::FIELD
            | lsp::CompletionItemKind::CONSTANT
            | lsp::CompletionItemKind::VALUE
            | lsp::CompletionItemKind::PROPERTY => "val ",
            lsp::CompletionItemKind::ENUM => "enum ",
            lsp::CompletionItemKind::KEYWORD => "",
            _ => return None,
        };
        let name = completion.label.replace("  ", " ").replace('\n', "");
        Some(scala_code_label(prefix, &name, language))
    }

    async fn label_for_symbol(
        &self,
        symbol: &language::Symbol,
        language: &Arc<Language>,
    ) -> Option<language::CodeLabel> {
        let prefix = match symbol.kind {
            language::SymbolKind::Module
            | language::SymbolKind::Class
            | language::SymbolKind::Interface
            | language::SymbolKind::Constructor => "class ",
            language::SymbolKind::Method | language::SymbolKind::Function => "def ",
            language::SymbolKind::Variable => "var ",
            language::SymbolKind::Property
            | language::SymbolKind::Field
            | language::SymbolKind::Constant => "val ",
            _ => "",
        };
        Some(scala_code_label(prefix, &symbol.name, language))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Hsla;
    use rope::Rope;
    use theme::SyntaxTheme;

    const HIGHLIGHT_NAMES: [&str; 6] = [
        "type",
        "type.builtin",
        "type.parameter",
        "variable",
        "property",
        "function",
    ];

    fn highlight_at(source: &str, needle: &str) -> Option<&'static str> {
        let language = crate::language("scala", tree_sitter_scala::LANGUAGE.into());
        let theme = SyntaxTheme::new_test(HIGHLIGHT_NAMES.map(|name| (name, Hsla::default())));
        language.set_theme(&theme);
        let grammar = language.grammar().unwrap();
        let offset = source.find(needle).unwrap();
        let (_, highlight_id) = language
            .highlight_text(&Rope::from(source), 0..source.len())
            .into_iter()
            .find(|(range, _)| range.contains(&offset))?;
        HIGHLIGHT_NAMES
            .into_iter()
            .find(|name| grammar.highlight_id_for_name(name) == Some(highlight_id))
    }

    #[test]
    fn primitive_types_and_context_bounds_are_highlighted_like_intellij() {
        let method = "object A {\n  def f(bytes: Array[Byte]): Int = 1\n}\n";
        let lambda = "object A {\n  val f = (_: Array[Byte]) => 1\n}\n";
        let bound = "object A {\n  def f[F[_]: MonadThrow]: Int = 1\n}\n";
        assert_eq!(highlight_at(method, "Byte"), Some("type.builtin"));
        assert_eq!(highlight_at(lambda, "Byte"), Some("type.builtin"));
        assert_eq!(highlight_at(bound, "MonadThrow"), Some("type.parameter"));
    }

    #[test]
    fn run_and_debug_lenses_become_debug_scenarios() {
        let main_params = json!({
            "targets": [{ "uri": "file:///p/?id=root" }],
            "dataKind": "scala-main-class",
            "data": { "class": "hello.run", "arguments": [], "jvmOptions": [] }
        });
        let run =
            metals_session_scenario(METALS_RUN_SESSION_COMMAND, &[main_params.clone()]).unwrap();
        assert_eq!(run.adapter.as_ref(), "Metals");
        assert_eq!(run.label.as_ref(), "Run hello.run");
        assert_eq!(run.config["noDebug"], json!(true));
        assert_eq!(run.config["request"], json!("launch"));
        assert_eq!(run.config["targets"], main_params["targets"]);

        let test_params = json!({
            "targets": [{ "uri": "file:///p/?id=root-test" }],
            "dataKind": "scala-test-suites-selection",
            "data": { "suites": [{ "className": "hello.GreeterSuite", "tests": [] }] }
        });
        let debug = metals_session_scenario(METALS_DEBUG_SESSION_COMMAND, &[test_params]).unwrap();
        assert_eq!(debug.label.as_ref(), "Debug hello.GreeterSuite");
        assert_eq!(debug.config["noDebug"], json!(false));

        assert!(metals_session_scenario("doctor-run", &[json!({})]).is_none());
        assert!(metals_session_scenario(METALS_RUN_SESSION_COMMAND, &[]).is_none());
    }
}
