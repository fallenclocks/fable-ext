//! Unified FableExt developer CLI library (`new`, `check`, `inspect`, `pack`, `codegen`, `recon`).
//!
//! This crate sits at the cross-platform CLI layer: it forbids `unsafe` code completely,
//! has zero Win32/DirectX 12 dependencies, and bridges `fablex-formats` with the
//! engine-agnostic `fablex-scene` and `fablex-script` subsystems.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bxml_adapter;
pub mod cli;
pub mod codes;
pub mod commands;
pub mod mesh;
pub mod mod_library;
pub mod schemas;

use std::process::ExitCode;

pub use cli::{
    AddrlibArgs, AddrlibCommand, ApiArgs, BenchArgs, BenchCommand, BisectArgs, BisectCommand,
    CheckArgs, Cli, CodegenArgs, Commands, ConflictsArgs, DoctorArgs, ExplainArgs, InspectArgs,
    InstallArgs, LockArgs, LockCommand, McpArgs, MeshArgs, MeshCommand, ModManager, ModTier,
    ModsArgs, ModsCommand, NewArgs, ObservationsArgs, ObservationsCommand, PackArgs, PatchGenArgs,
    PatchNumericMode, ReconArgs, SaveArgs, SaveCommand, SyncPreviewArgs, SyncSdkArgs, TestArgs,
    TextureArgs, TextureCommand, TextureContainerArg, UninstallArgs, UpdateArgs,
};

/// Canonical workspace crate name for `fablex-cli`.
pub const CRATE_NAME: &str = "fablex-cli";

/// Embedded `fablex --version` string including the build commit hash (`#278`).
pub const CLI_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("FABLEX_GIT_SHA"), ")");

/// Short git commit hash embedded at build time, if available (`#278`).
#[must_use]
pub fn build_commit_hash() -> Option<&'static str> {
    let sha = option_env!("FABLEX_GIT_SHA").unwrap_or("").trim();
    if sha.is_empty() || sha == "unknown" {
        None
    } else {
        Some(sha)
    }
}

/// Release tag embedded at build time (e.g. `"v0.1.0"`), or `None` on development builds (`#282`).
#[must_use]
pub fn build_release_tag() -> Option<&'static str> {
    let tag = option_env!("FABLEX_RELEASE_TAG").unwrap_or("").trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag)
    }
}

/// Direct internal workspace dependencies locked for `fablex-cli`.
pub const WORKSPACE_DEPS: &[&str] = &[
    fablex_abi::CRATE_NAME,
    fablex_sdk::CRATE_NAME,
    "fablex-formats",
    fablex_bridge_api::CRATE_NAME,
    fablex_addrlib::CRATE_NAME,
    fablex_scene::CRATE_NAME,
    fablex_character::CRATE_NAME,
    fablex_script::CRATE_NAME,
    "fablex-bxml",
];

/// Verifies `fablex-formats` link in `fablex-cli`.
#[must_use]
pub fn format_detection_ready() -> bool {
    fablex_formats::detect_format(&[], None) == fablex_formats::AssetFormat::Unknown
}

/// Dispatches a parsed [`Cli`] command and returns the process [`ExitCode`].
pub fn run(cli: Cli) -> ExitCode {
    match cli.command {
        #[cfg(feature = "full-dev")]
        Commands::New(args) => match commands::new::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Run(args) => match commands::run::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Test(args) => match commands::test::execute(&args) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Live(args) => match commands::live::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Dev(args) => match commands::dev::execute(&args) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Check(args) => match commands::check::execute(&args) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Conflicts(args) => match commands::conflicts::execute(&args) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Inspect(args) => match commands::inspect::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Pack(args) => match commands::pack::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::SyncSdk(args) => match commands::sync_sdk::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Names(args) => match commands::names::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Codegen(args) => match commands::codegen::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Addrlib(args) => match commands::addrlib::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Bench(args) => match commands::bench::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Doctor(args) => match commands::doctor::execute(&args) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(2)
            }
        },
        Commands::Explain(args) => match commands::explain::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Api(args) => match commands::api::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Mcp(args) => match commands::mcp::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Observations(args) => match commands::observations::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Save(args) => match commands::save::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Texture(args) => match commands::texture::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::PatchGen(args) => match commands::patch_gen::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Bisect(args) => match commands::bisect::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Lock(args) => match commands::lock::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Install(args) => match commands::manage::execute_install(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Uninstall(args) => match commands::manage::execute_uninstall(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Update(args) => match commands::manage::execute_update(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        Commands::Mods(args) => match commands::manage::execute_mods(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Recon(args) => match commands::recon::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Explore(args) => match commands::explore::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::Mesh(args) => match commands::mesh::execute(&args) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
        #[cfg(feature = "full-dev")]
        Commands::SyncPreview(args) => match commands::sync_preview::execute(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        },
    }
}

/// Compile whole cookbook plugins against the SDK in the workspace. Their
/// Markdown sources live outside the distributable SDK crate. The
/// `docs_code_blocks` test checks every whole plugin page is included here.
#[cfg(doctest)]
mod docs_pages {
    #[doc = include_str!("../../../docs/src/content/docs/cookbook/tier3-native-plugins.md")]
    struct Tier3NativePlugins;
    #[doc = include_str!("../../../docs/src/content/docs/cookbook/expose-a-framework-api.md")]
    struct ExposeAFrameworkApi;
}
