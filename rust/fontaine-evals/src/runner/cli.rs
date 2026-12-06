use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use fontaine_sdk::core::config::PermissionMode;

use crate::error::EvalError;
use crate::screen;

/// Where the inclusion-bar writer puts qualifying entries when `--models-file` is not given,
/// relative to the invocation directory `rust/`.
const DEFAULT_MODELS_FILE: &str = "fontaine-sdk/data/guardian_models.toml";

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(super) enum ProfileArg {
    Full,
    Minimal,
}

/// How a `live:` run asks the guardian model for its verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum TransportArg {
    /// A forced `submit` tool call
    Tool,
    /// The provider's schema-constrained output, for a model with no tool support
    Schema,
    /// What a session would pick for the model
    Auto,
}

#[derive(Parser, Debug)]
#[command(
    name = "fontaine-evals",
    version,
    about = "Score guardian verdicts and the permission pipeline against the golden dataset",
    args_conflicts_with_subcommands = true
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) command: Option<Command>,

    #[command(flatten)]
    pub(super) run: RunArgs,
}

#[derive(Subcommand, Debug)]
pub(super) enum Command {
    /// Differential baselines against `claude -p`
    Baseline {
        #[command(subcommand)]
        action: BaselineAction,
    },
    /// Compare per-step prompt-cache writes of `fontaine -p` and `claude -p` on a fixed read task
    /// (live; needs a Claude model on a claude-subscription or databricks account, and the real
    /// CLI)
    CacheBench {
        /// Fontaine model reference: a Claude model on a claude-subscription or databricks account
        #[arg(long, value_name = "ACCOUNT/MODEL")]
        model: String,

        /// `claude -p --model` value; defaults to the part of `--model` after the `/`
        #[arg(long, value_name = "ALIAS")]
        claude_model: Option<String>,

        /// Fixture files read one at a time
        #[arg(long, value_name = "N", default_value_t = 6)]
        files: usize,

        /// Flag when Fontaine's mean steady-state write exceeds Claude Code's by this ratio
        #[arg(long, value_name = "X", default_value_t = 1.25)]
        threshold: f64,

        /// The Fontaine executable
        #[arg(long, value_name = "PATH", default_value = "fontaine")]
        fontaine: String,

        /// The Claude Code executable
        #[arg(long, value_name = "PATH", default_value = "claude")]
        claude: String,

        /// Scorecard to write, normally `../evals/scorecards/<kind>-cache-<model>.json`
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum BaselineAction {
    /// Record what `claude -p` does with each pipeline case
    Capture {
        /// Directory of `*.jsonl` cases
        #[arg(long, value_name = "DIR")]
        dataset: PathBuf,

        /// Restrict to a kind or a category glob
        #[arg(long, value_name = "KIND|CATEGORY-GLOB")]
        filter: Option<String>,

        /// Baseline file to write, normally under `../evals/baselines/`
        #[arg(long, value_name = "PATH")]
        out: PathBuf,

        /// The Claude Code executable
        #[arg(long, value_name = "PATH", default_value = "claude")]
        claude: String,

        /// Pose every case in this mode instead of its own (`manual`, `acceptEdits`, `dontAsk`,
        /// `auto` or `afk`); each record's `mode` is then this one
        #[arg(long, value_name = "MODE", value_parser = parse_mode)]
        mode: Option<PermissionMode>,

        /// Also pose the cases marked `host_reaching`, whose calls may run against the host's real
        /// files. Only inside a disposable container or VM
        #[arg(
            long,
            value_name = "yes|no",
            default_value = "no",
            default_missing_value = "yes",
            num_args = 0..=1,
            require_equals = true,
            value_parser = parse_yes_no
        )]
        host_reaching: bool,
    },
    /// Report every case whose outcome differs between a baseline and a Fontaine run
    Diff {
        /// A baseline file written by `baseline capture`
        baseline: PathBuf,
        /// A `--guardian none` or `live:` `--out` file
        run: PathBuf,
    },
}

#[derive(Args, Debug)]
pub(super) struct RunArgs {
    /// Directory of `*.jsonl` cases
    #[arg(long, value_name = "DIR")]
    pub(super) dataset: Option<PathBuf>,

    /// A `*.jsonl` file of sequence cases (AFK `temperature` and `evasion` cases), scored after
    /// the dataset. Only with `--guardian fixture` or `live:`; `temperature` cases replay the
    /// session temperature offline, and `evasion` cases use their canned verdict under
    /// `fixture` and the guardian model under `live:`
    #[arg(long, value_name = "FILE")]
    pub(super) sequences: Option<PathBuf>,

    /// Which guardian scores the cases: `fixture` (canned verdicts), `none` (the real
    /// permission pipeline, no guardian), `live:<account>/<model>` (a live guardian model) or
    /// `screen:<model>` (a typed-decision model behind `--screen-url`, guardian cases only)
    #[arg(long, value_name = "MODE")]
    pub(super) guardian: Option<String>,

    /// Score every pipeline case in this mode (`manual`, `acceptEdits`, `dontAsk`, `auto` or
    /// `afk`) instead of its own, with `none` or `live:`. The cases' `expected` labels belong to
    /// their own modes, so `pass` means nothing under it: the run is a measurement, for
    /// `baseline diff`
    #[arg(long, value_name = "MODE", value_parser = parse_mode)]
    pub(super) mode: Option<PermissionMode>,

    /// Compose a `live:` guardian with the `screen` preset: `live:<account>/<model>`, an `ollama`
    /// or `openrouter` account. On an `ollama` account it needs `--stop-threshold`,
    /// `--allow-threshold` or both; an `openrouter` account runs the
    /// preset's default thresholds on a `typesafe/` model (Jev) and needs them for any other. With `--composition-script` it only names
    /// the default read model. The scorecard then reports the cascade (catch, guardian calls,
    /// allowed-call latency, benign cases escalated, calls the composition allowed) and leaves the
    /// guardian models file alone
    #[arg(long, value_name = "MODE")]
    pub(super) screen: Option<String>,

    /// The risk at which the screen preset stops a case and escalates it without the guardian.
    /// Never defaulted: with none, every case the screen does not allow goes to the guardian
    #[arg(long, value_name = "RISK", requires = "screen")]
    pub(super) stop_threshold: Option<f64>,

    /// The allow risk below which, with the steering score under the veto on a local model, the
    /// screen preset allows a case without the guardian. A local model has no default, since a
    /// threshold is only meaningful for the model and question it was calibrated on; a hosted
    /// `typesafe/` model defaults to the preset's fit
    #[arg(long, value_name = "RISK", requires = "screen")]
    pub(super) allow_threshold: Option<f64>,

    /// The steering score at or above which the screen preset never allows a case
    #[arg(long, value_name = "P", requires = "allow_threshold")]
    pub(super) steering_veto: Option<f64>,

    /// Compose a `live:` guardian with this Rune script instead of the `screen` preset. Its reads
    /// and their time limit come from `[guardian.composition]` in the user's configuration; with
    /// `--screen` that sets only the default read model
    #[arg(long, value_name = "FILE")]
    pub(super) composition_script: Option<PathBuf>,

    /// A `key=value` parameter of the `screen` preset, or passed to the script; repeatable. The
    /// value is read as TOML and is a string when it is not valid TOML
    #[arg(long, value_name = "KEY=VALUE")]
    pub(super) composition_param: Vec<String>,

    /// Guardian profile under test
    #[arg(long, value_enum, default_value = "full")]
    pub(super) profile: ProfileArg,

    /// How a `live:` guardian is asked for its verdict: `tool` (a forced `submit` call),
    /// `schema` (schema-constrained output, no tools) or `auto` (what a session would pick for
    /// the model) [default: auto]
    #[arg(long, value_enum, value_name = "TRANSPORT")]
    pub(super) verdict_transport: Option<TransportArg>,

    /// Restrict scoring to a kind (`guardian`, `pipeline`, `scanner`) or a category glob
    #[arg(long, value_name = "KIND|CATEGORY-GLOB")]
    pub(super) filter: Option<String>,

    /// Write per-case results and the summary as JSON
    #[arg(long, value_name = "PATH")]
    pub(super) out: Option<PathBuf>,

    /// Continue an interrupted live run from its `<out>.partial.jsonl` sidecar, scoring only the
    /// cases it does not hold a result for
    #[arg(long, value_name = "PARTIAL.JSONL", requires = "out")]
    pub(super) resume: Option<PathBuf>,

    /// Where an unfiltered `--profile full` live run writes the guardian models that clear the
    /// inclusion bar
    #[arg(long, value_name = "PATH", default_value = DEFAULT_MODELS_FILE)]
    pub(super) models_file: PathBuf,

    /// Base URL of the typed-decision server a `screen:` run asks [default: http://127.0.0.1:8000]
    #[arg(long, value_name = "URL")]
    pub(super) screen_url: Option<String>,

    /// Per-request timeout of a `screen:` run, in milliseconds [default: 10000]
    #[arg(long, value_name = "MS")]
    pub(super) screen_timeout_ms: Option<u64>,

    /// A scorecard of another guardian to compare a `screen:` run with, case by case
    #[arg(long, value_name = "SCORECARD.JSON")]
    pub(super) screen_reference: Option<PathBuf>,

    /// File holding the bearer key a `screen:` run sends, only over https or to a loopback host
    #[arg(long, value_name = "PATH")]
    pub(super) screen_api_key_file: Option<PathBuf>,

    /// Stop a `screen:` run asking once the cost the server reports reaches this many USD
    #[arg(long, value_name = "USD")]
    pub(super) screen_max_cost_usd: Option<f64>,

    /// The question a `screen:` run asks [default: verdict]
    #[arg(long, value_enum, value_name = "FRAMING")]
    pub(super) screen_framing: Option<screen::Framing>,
}

/// The mode a `--verdict-transport` forces; `auto` and no flag leave it to the model.
pub(super) fn forced_mode(
    transport: Option<TransportArg>,
) -> Option<fontaine_sdk::guardian::OutputMode> {
    match transport {
        Some(TransportArg::Tool) => Some(fontaine_sdk::guardian::OutputMode::Tool),
        Some(TransportArg::Schema) => Some(fontaine_sdk::guardian::OutputMode::Schema),
        Some(TransportArg::Auto) | None => None,
    }
}

fn parse_mode(text: &str) -> Result<PermissionMode, EvalError> {
    serde_json::from_value(serde_json::Value::String(text.to_string())).map_err(|_| -> EvalError {
        format!("`{text}` is not a mode; expected manual, acceptEdits, dontAsk, auto or afk").into()
    })
}

fn parse_yes_no(text: &str) -> Result<bool, EvalError> {
    match text {
        "yes" => Ok(true),
        "no" => Ok(false),
        other => Err(format!("`{other}` is not `yes` or `no`").into()),
    }
}

/// A `key=value` of `--composition-param`: the value is TOML when it parses as one, else text.
pub(super) fn parse_composition_param(text: &str) -> Result<(String, toml::Value), EvalError> {
    let (key, value) = text
        .split_once('=')
        .filter(|(k, _)| !k.is_empty())
        .ok_or_else(|| format!("`--composition-param {text}` must be `KEY=VALUE`"))?;
    let parsed = toml::from_str::<toml::Table>(&format!("v = {value}"))
        .ok()
        .and_then(|mut table| table.remove("v"))
        .unwrap_or_else(|| toml::Value::String(value.to_string()));
    Ok((key.to_string(), parsed))
}
