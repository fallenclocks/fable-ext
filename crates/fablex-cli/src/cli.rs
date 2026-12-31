//! Command-line argument definitions for the unified `fablex` CLI (`clap` derive).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Unified FableExt mod authoring, validation, inspection, packaging, and codegen CLI.
#[derive(Debug, Parser)]
#[command(name = "fablex", version = crate::CLI_VERSION, propagate_version = true)]
#[cfg_attr(
    feature = "full-dev",
    command(
        about = "Unified FableExt CLI (new, run, dev, check, inspect, pack, texture, patch-gen, bisect, lock, save, install, uninstall, update, mods, doctor, explain, api)"
    )
)]
#[cfg_attr(
    not(feature = "full-dev"),
    command(
        about = "FableExt player & mod-manager CLI (check, doctor, explain, bisect, lock, save, install, uninstall, update, mods)"
    )
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Commands,
}

/// Top-level `fablex` subcommands.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Scaffold a new FableExt mod: `--lang lua`, `--lang rust`, `--lang cpp`, or `--tier asset`.
    #[cfg(feature = "full-dev")]
    New(NewArgs),
    /// Quick-check mods in a headless mock game, optionally hot-reloading. Test in the real game
    /// too (`fablex dev`).
    #[cfg(feature = "full-dev")]
    Run(RunArgs),
    /// Run offline Lua unit tests (`tests/*.test.lua`) for a mod or `FableExtMods/` folder.
    #[cfg(feature = "full-dev")]
    Test(TestArgs),
    /// Work on a mod in the real game: check it, copy it into `FableExtMods/`, turn on hot
    /// reload, and keep it in sync while you edit.
    #[cfg(feature = "full-dev")]
    Dev(DevArgs),
    /// Validate mod manifests, load order, patches, Lua 5.4 scripts, and ForzaTech assets.
    Check(CheckArgs),
    /// Analyze a `FableExtMods/` folder for manifest, VFS, patch, pipeline, and keybind conflicts.
    Conflicts(ConflictsArgs),
    /// Inspect ForzaTech binary assets, archives, SQLite `.slt` tables, or `.bxml` patch traces.
    #[cfg(feature = "full-dev")]
    Inspect(InspectArgs),
    /// Run preflight validation and package a mod into a Nexus/MO2-ready `.zip` archive.
    #[cfg(feature = "full-dev")]
    Pack(PackArgs),
    /// Refresh embedded JSON Schemas, LuaLS stubs, and C/C++ SDK headers inside a mod folder.
    #[cfg(feature = "full-dev")]
    SyncSdk(SyncSdkArgs),
    /// Let your editor suggest the game's own item, quest and other names in a Lua mod. Reads them
    /// from your copy of the game into a file that stays on your PC.
    #[cfg(feature = "full-dev")]
    Names(NamesArgs),
    /// Generate or drift-check `sdk-types/fablex_sdk.h`, `fablex_api.lua` and `fablex_api.json`.
    #[cfg(feature = "full-dev")]
    Codegen(CodegenArgs),
    /// Validate, scan and regenerate the address library ID table (`fablex-ids.json`).
    #[cfg(feature = "full-dev")]
    Addrlib(AddrlibArgs),
    /// Compare gameplay test reports (`bench-report.json`) with the last good run.
    #[cfg(feature = "full-dev")]
    Bench(BenchArgs),
    /// Analyze Day-1 Recon Mode reports (`recon_report.json` / `recon.log`) or offline PE32+ binaries.
    #[cfg(feature = "full-dev")]
    Recon(ReconArgs),
    /// Inspect, survey and lint `.modelbin` meshes.
    #[cfg(feature = "full-dev")]
    Mesh(MeshArgs),
    /// Browse game types (RTTI), address library IDs and, in the mock game, live objects:
    /// the same view as the in-game explorer window and console.
    #[cfg(feature = "full-dev")]
    Explore(ExploreArgs),
    /// For players: check a FableExt install and explain, in plain words, why it is not working.
    Doctor(DoctorArgs),
    /// Explain an `FX-*` code in plain words and say what to do about it.
    Explain(ExplainArgs),
    /// Look up the Lua API: a function's signature, parameters and description.
    #[cfg(feature = "full-dev")]
    Api(ApiArgs),
    /// Start a read-only Model Context Protocol (MCP) JSON-RPC stdio server for AI coding assistants.
    #[cfg(feature = "full-dev")]
    Mcp(McpArgs),
    /// Talk to the running game: run Lua, follow the log, watch values, reload a mod.
    ///
    /// The game listens when `[dev] live_link = true` is set in `fablex.toml`, which `fablex dev`
    /// does. Only programs of your own Windows user can connect, never the network.
    #[cfg(feature = "full-dev")]
    Live(LiveArgs),
    /// Developer tool: export typed metadata observations for Sledgehammer's offline
    /// discovery, or check an exchange file. Reads the game folder only; prints counts only.
    #[cfg(feature = "full-dev")]
    Observations(ObservationsArgs),
    /// Inspect, diff, verify, back up, restore, recover, migrate, or manage parked mod data in `<save>.fablex` co-save files.
    Save(SaveArgs),
    /// Compile, unpack, inspect, and lint `.dds` <-> ForzaTech `.swatchbin` / `.pb` textures.
    #[cfg(feature = "full-dev")]
    Texture(TextureArgs),
    /// Synthesize an attribute-keyed `.patch.json` diff from `(base, edited)` `.bxml`, `.xml` or `.str` files.
    #[cfg(feature = "full-dev")]
    PatchGen(PatchGenArgs),
    /// Dependency-aware DAG load-order & crash bisector (`start`, `good`, `bad`, `status`, `reset`, `run`).
    Bisect(BisectArgs),
    /// Export, verify, or diff deterministic cryptographic modpack & bug-repro lockfiles (`fablex.lock.json`).
    Lock(LockArgs),
    /// Install a FableExt mod archive (`.zip`) or extracted folder cleanly into `FableExtMods/`.
    Install(InstallArgs),
    /// Uninstall a mod from `FableExtMods/` with dependency checks and optional config purge.
    Uninstall(UninstallArgs),
    /// Offline inventory and catalog version check for installed mods and the address-library ID table.
    Update(UpdateArgs),
    /// List, enable, disable, or reorder mods in `FableExtMods/` (headless mod-manager contract).
    Mods(ModsArgs),
    /// Sledgehammer Desktop `package-sync-v1` checker: read-only preview that projects a
    /// verified address package onto a baseline ID table and writes a staged candidate JSON.
    #[cfg(feature = "full-dev")]
    SyncPreview(SyncPreviewArgs),
}

/// Arguments for `fablex save`.
#[derive(Debug, Clone, Args)]
pub struct SaveArgs {
    /// Co-save subcommand (`show`, `diff`, `verify`, `park`, `migrate`, `backup`, `restore`, `recover`).
    #[command(subcommand)]
    pub command: SaveCommand,
}

/// `fablex save` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum SaveCommand {
    /// Summarize a `.fablex` co-save's header, pairing metadata, and per-mod contents.
    Show {
        /// Path to the `.fablex` co-save file.
        file: PathBuf,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Show changed keys per mod between two `.fablex` co-saves (or the newer file's change
    /// journal when the older file is missing or `--journal` is passed).
    Diff {
        /// Path to the older `.fablex` co-save file.
        older: PathBuf,
        /// Path to the newer `.fablex` co-save file.
        newer: PathBuf,
        /// Display the newer co-save's embedded change journal instead of diffing two files.
        #[arg(long)]
        journal: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Verify a `.fablex` co-save's CRC-32 checksums and optional SHA-256 pairing against a save.
    Verify {
        /// Path to the `.fablex` co-save file.
        cosave: PathBuf,
        /// Optional path to the paired game save file to verify SHA-256 binding against.
        #[arg(long, value_name = "PATH")]
        save: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// List or drop parked mod data stored inside a `.fablex` co-save.
    Park {
        /// Path to the `.fablex` co-save file.
        file: PathBuf,
        /// List parked mods (default action when `--drop` is omitted).
        #[arg(long)]
        list: bool,
        /// Permanently drop parked data for the specified `mod_id` and rewrite the co-save.
        #[arg(long, value_name = "MOD_ID")]
        drop: Option<String>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Execute declarative `cosave.migrations` step chains from installed mod manifests on a co-save.
    Migrate {
        /// Path to a `.fablex` co-save, or to a game save whose co-save is in `<MODS_DIR>/_saves`.
        file: PathBuf,
        /// Path to `FableExtMods/` directory containing installed mod manifests.
        #[arg(long, value_name = "MODS_DIR")]
        mods: PathBuf,
        /// Validate and simulate migrations in memory without modifying the `.fablex` file on disk.
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Validate and create a timestamped backup of a `.fablex` co-save (and optionally its paired save).
    Backup {
        /// Path to a `.fablex` co-save, or (in the game folder) to a game save that has one.
        file: PathBuf,
        /// Output backup path or directory (defaults to `<cosave>.bak.<unix_ts>`).
        #[arg(short, long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Also back up the paired game save file alongside the co-save backup when present.
        #[arg(long)]
        include_save: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Validate a backup `.fablex` file and restore it atomically, preserving any overwritten target as a safety backup.
    Restore {
        /// Path to the backup co-save file (e.g. `slot1.fablex.bak.1`).
        backup: PathBuf,
        /// Destination `.fablex` path (defaults to stripping `.bak` / `.bak.<N>` from `backup`).
        #[arg(long, value_name = "PATH")]
        to: Option<PathBuf>,
        /// Allow restoring even when the backup's bound save hash differs from the current save file.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Scan the co-save folder for damaged co-saves, `.fablex.bak.<N>` rolling backups, orphaned `.pending`, and stale `.tmp` files.
    Recover {
        /// `FableExtMods/_saves`, or another folder with `.fablex` files.
        save_dir: PathBuf,
        /// Apply safe recovery steps (quarantine damaged `.fablex` and restore newest valid `.fablex.bak.<N>`, remove stale `.tmp`).
        #[arg(long)]
        apply: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Arguments for `fablex install`.
#[derive(Debug, Clone, Args)]
pub struct InstallArgs {
    /// Path to a FableExt mod `.zip` archive or extracted mod folder.
    pub source: PathBuf,
    /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`; defaults to current folder).
    #[arg(long, value_name = "MODS_DIR")]
    pub mods_dir: Option<PathBuf>,
    /// Replace an existing installed copy of the same `mod_id` atomically.
    #[arg(long)]
    pub force: bool,
    /// Validate and display the installation plan without writing files.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON (`fablex.install/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex uninstall`.
#[derive(Debug, Clone, Args)]
pub struct UninstallArgs {
    /// Lowercase mod identifier to remove from `FableExtMods/`.
    pub mod_id: String,
    /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`; defaults to current folder).
    #[arg(long, value_name = "MODS_DIR")]
    pub mods_dir: Option<PathBuf>,
    /// Also delete the user's `_config/<mod_id>.toml` settings file if present.
    #[arg(long)]
    pub purge_config: bool,
    /// Remove even when another enabled mod lists this mod in `dependencies`.
    #[arg(long)]
    pub force: bool,
    /// Emit machine-readable JSON (`fablex.uninstall/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex update`.
#[derive(Debug, Clone, Args)]
pub struct UpdateArgs {
    /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`; defaults to current folder).
    #[arg(long, value_name = "MODS_DIR")]
    pub mods_dir: Option<PathBuf>,
    /// Optional local JSON catalog file (`{ "id_table_version": N, "mods": { "<id>": { "version": "1.2.0" } } }`) to compare against offline.
    #[arg(long, value_name = "JSON")]
    pub catalog: Option<PathBuf>,
    /// Emit machine-readable JSON (`fablex.update/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex mods`.
#[derive(Debug, Clone, Args)]
pub struct ModsArgs {
    /// Mod management subcommand (`list`, `enable`, `disable`, `order`).
    #[command(subcommand)]
    pub command: ModsCommand,
}

/// `fablex mods` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum ModsCommand {
    /// List installed mods with load-order index, enabled state, trust level, tiers, and Nexus IDs.
    List {
        /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`).
        #[arg(long, value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON (`fablex.mods/1`) on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Enable a previously disabled mod by removing it from `_config/disabled_mods.toml`.
    Enable {
        /// Mod identifier to enable.
        mod_id: String,
        /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`).
        #[arg(long, value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON (`fablex.mods/1`) on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Disable a mod on future launches by recording it in `_config/disabled_mods.toml`.
    Disable {
        /// Mod identifier to disable.
        mod_id: String,
        /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`).
        #[arg(long, value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON (`fablex.mods/1`) on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Inspect, set, move, or reset `FableExtMods/fablex_load_order.json`.
    Order {
        /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`).
        #[arg(long, value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Replace the explicit load order with this comma-separated list of `mod_id`s.
        #[arg(long, value_name = "ID1,ID2,...", conflicts_with_all = ["move_mod", "reset"])]
        set: Option<String>,
        /// Move a single `mod_id` relative to another (`--before` or `--after`).
        #[arg(long = "move", value_name = "MOD_ID", conflicts_with_all = ["set", "reset"])]
        move_mod: Option<String>,
        /// With `--move`: place the moved mod immediately before this `mod_id`.
        #[arg(
            long,
            value_name = "MOD_ID",
            requires = "move_mod",
            conflicts_with = "after"
        )]
        before: Option<String>,
        /// With `--move`: place the moved mod immediately after this `mod_id`.
        #[arg(
            long,
            value_name = "MOD_ID",
            requires = "move_mod",
            conflicts_with = "before"
        )]
        after: Option<String>,
        /// Delete `fablex_load_order.json` to return to automatic topological load order.
        #[arg(long, conflicts_with_all = ["set", "move_mod"])]
        reset: bool,
        /// Emit machine-readable JSON (`fablex.mods/1`) on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// ForzaTech `.swatchbin` / `.pb` container layout for `fablex texture pack --container`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum TextureContainerArg {
    /// ForzaTech PC `'Grub'` v1.1 bundle with `TXCB` v0.0 + `TXCH` metadata (default).
    #[default]
    GrubPc,
    /// ForzaTech Durango `'Grub'` v1.1 bundle with `TXCB` v2.0 + compact `TXCH` metadata.
    GrubDurango,
    /// Standalone `TXCB` v1 header + raw mip payload.
    DirectTxcb,
}

/// Arguments for `fablex texture`.
#[derive(Debug, Clone, Args)]
pub struct TextureArgs {
    /// Texture subcommand (`info`, `pack`, `unpack`, `check`).
    #[command(subcommand)]
    pub command: TextureCommand,
}

/// `fablex texture` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum TextureCommand {
    /// Inspect `.dds`, `.swatchbin`, or `.pb` texture dimensions, format, mip chain, and D3D12 lints.
    Info {
        /// Path to a `.dds`, `.swatchbin`, `.pb`, or `.zip` game archive (with `--entry`).
        file: PathBuf,
        /// Optional archive member path inside a `.zip` game archive.
        #[arg(long, value_name = "ARCHIVE_PATH")]
        entry: Option<String>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Compile a standard `.dds` texture into a ForzaTech `.swatchbin` / `.pb` container.
    Pack {
        /// Input `.dds` file (legacy FourCC/bitmask or `DX10` extended header).
        input: PathBuf,
        /// Output `.swatchbin` / `.pb` path (defaults to `<input>.swatchbin`).
        #[arg(short, long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Target ForzaTech texture container layout.
        #[arg(long, value_enum, default_value_t = TextureContainerArg::GrubPc)]
        container: TextureContainerArg,
        /// Optional 36-char texture GUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) stored in `TXCH`.
        #[arg(long, value_name = "UUID")]
        guid: Option<String>,
        /// Force sRGB gamma transfer curve on sRGB-capable formats (`BC1`/`BC2`/`BC3`/`BC7`/`RGBA8`/`BGRA8`).
        #[arg(long, conflicts_with = "linear")]
        srgb: bool,
        /// Force linear UNORM transfer curve on sRGB-capable formats (recommended for normal/mask maps).
        #[arg(long, conflicts_with = "srgb")]
        linear: bool,
        /// Fail on warnings (such as sRGB normal maps or trailing bytes) in addition to errors.
        #[arg(long)]
        strict: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Extract a ForzaTech `.swatchbin` or `.pb` container into a standard `DX10` `.dds` file.
    Unpack {
        /// Input `.swatchbin`, `.pb`, or `.zip` game archive (with `--entry`).
        input: PathBuf,
        /// Output `.dds` path (defaults to `<input>.dds`).
        #[arg(short, long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Optional archive member path inside a `.zip` game archive.
        #[arg(long, value_name = "ARCHIVE_PATH")]
        entry: Option<String>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Run DirectX 12 texture alignment, mip-chain, and sRGB normal-map lints on a file or mod folder.
    Check {
        /// File (`.dds`, `.swatchbin`, `.pb`), mod folder, or `FableExtMods/` directory.
        path: PathBuf,
        /// Promote warnings to non-zero exit failures.
        #[arg(long)]
        strict: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Numeric attribute diff mode for `fablex patch-gen --numeric`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PatchNumericMode {
    /// Emit `set` (or `set_if_default` with `--weak`).
    #[default]
    Set,
    /// Emit composable `add` (`edited - base`) on modified numeric attributes.
    Add,
    /// Emit composable `multiply` (`edited / base`) on modified non-zero numeric attributes.
    Multiply,
}

/// Arguments for `fablex patch-gen`.
#[derive(Debug, Clone, Args)]
pub struct PatchGenArgs {
    /// Base `.bxml`, `.xml`, `.str`, or `DataDocument` `.json` file.
    pub base: PathBuf,
    /// Edited `.bxml`, `.xml`, `.str`, or `DataDocument` `.json` file.
    pub edited: PathBuf,
    /// Target virtual path written into `PatchDocument.target` (inferred from `assets/<rel>` if omitted).
    #[arg(long, value_name = "VPATH")]
    pub target: Option<String>,
    /// Write the synthesized `.patch.json` to this file (prints to stdout when omitted).
    #[arg(short, long, value_name = "OUT_PATCH_JSON")]
    pub out: Option<PathBuf>,
    /// Strategy for numeric (`i32`, `f32`, `vec3`) attribute changes.
    #[arg(long, value_enum, default_value_t = PatchNumericMode::Set)]
    pub numeric: PatchNumericMode,
    /// Emit `set_if_default` weak overrides instead of strong `set` overrides.
    #[arg(long)]
    pub weak: bool,
    /// Emit `upsert` instead of `append` for newly added keyed elements.
    #[arg(long)]
    pub prefer_upsert: bool,
    /// Mark the generated `PatchDocument` as `exclusive: true`.
    #[arg(long)]
    pub exclusive: bool,
    /// Optional human-readable description written into the `PatchDocument`.
    #[arg(long, value_name = "TEXT")]
    pub description: Option<String>,
    /// Emit a structured JSON synthesis report on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex bisect`.
#[derive(Debug, Clone, Args)]
pub struct BisectArgs {
    /// Bisect subcommand (`start`, `good`, `bad`, `status`, `reset`, `run`).
    #[command(subcommand)]
    pub command: BisectCommand,
}

/// `fablex bisect` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum BisectCommand {
    /// Begin a dependency-aware DAG bisection session and stage Step 1 in `_config/disabled_mods.toml`.
    Start {
        /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`; defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Mark the currently staged mod subset as `good` (fault did not happen) and stage the next split.
    Good {
        /// Path to `FableExtMods/` (defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Mark the currently staged mod subset as `bad` (fault reproduced) and stage the next split.
    Bad {
        /// Path to `FableExtMods/` (defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Show active bisect progress, enabled test mods, ranked suspects, and probe history.
    Status {
        /// Path to `FableExtMods/` (defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// End the bisect session and restore `_config/disabled_mods.toml` to its pre-bisect state.
    Reset {
        /// Path to `FableExtMods/` (defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Keep the isolated culprit mod disabled after restoring all other mods.
        #[arg(long)]
        disable_culprit: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Automatically bisect by running a shell/repro command (`0` = good, `125` = abort, other = bad).
    Run {
        /// Path to `FableExtMods/` (defaults to current folder).
        #[arg(value_name = "MODS_DIR")]
        mods_dir: Option<PathBuf>,
        /// Probe command executed per step (receives `FABLEX_MODS_DIR` and `FABLEX_BISECT_ACTIVE_MODS`).
        #[arg(long, value_name = "COMMAND")]
        cmd: String,
        /// Maximum probe iterations before stopping.
        #[arg(long, default_value_t = 32)]
        max_steps: usize,
        /// Classify each step automatically from `_runtime/logs/last_boot.json`, new
        /// `crash_report_*.zip` bundles (`attribution.json` / `causal.json`), and fatal
        /// `fablex.jsonl` faults even when `--cmd` exits 0.
        #[arg(long)]
        from_telemetry: bool,
        /// Leave bisect state and staged `disabled_mods.toml` on disk instead of restoring on completion.
        #[arg(long)]
        keep_state: bool,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Arguments for `fablex lock`.
#[derive(Debug, Clone, Args)]
pub struct LockArgs {
    /// Lockfile subcommand (`export`, `verify`, `diff`).
    #[command(subcommand)]
    pub command: LockCommand,
}

/// `fablex lock` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum LockCommand {
    /// Export a deterministic cryptographic modpack lockfile (`fablex.lock.json`).
    Export {
        /// Path to `FableExtMods/` directory.
        mods_dir: PathBuf,
        /// Output lockfile path (defaults to `<mods_dir>/fablex.lock.json`).
        #[arg(short, long, value_name = "LOCKFILE")]
        out: Option<PathBuf>,
        /// Optional game build version recorded in the lockfile.
        #[arg(long, value_name = "VER")]
        game_build: Option<String>,
        /// Include individual file entries (`path`, `size`, `sha256`) inside each locked mod.
        #[arg(long)]
        include_files: bool,
        /// Print the generated lockfile JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Verify that a `FableExtMods/` folder matches a `fablex.lock.json` lockfile byte-for-byte.
    Verify {
        /// Path to `FableExtMods/` directory.
        mods_dir: PathBuf,
        /// Explicit lockfile path (defaults to `<mods_dir>/fablex.lock.json`).
        #[arg(long, value_name = "LOCKFILE")]
        lock: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Compare two `fablex.lock.json` lockfiles for drift. A `FableExtMods/` directory is hashed
    /// from the files on disk (a lockfile saved inside it is ignored; pass its path instead).
    Diff {
        /// Baseline lockfile or `FableExtMods/` directory.
        a: PathBuf,
        /// Target lockfile or `FableExtMods/` directory.
        b: PathBuf,
        /// Emit machine-readable JSON on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Arguments for `fablex sync-preview` (Sledgehammer Desktop `package-sync-v1` protocol).
#[derive(Debug, Clone, Args)]
pub struct SyncPreviewArgs {
    /// Emit pure `sledgehammer.sync-preview/1` JSON on stdout (required).
    #[arg(long)]
    pub json: bool,
    /// Exact game executable matched by the address package (read-only).
    #[arg(long, value_name = "PATH")]
    pub exe: PathBuf,
    /// Known positive Steam build ID for this exact executable.
    #[arg(long)]
    pub steam_build_id: Option<u64>,
    /// Known version string for this exact executable.
    #[arg(long)]
    pub exe_version: Option<String>,
    /// Existing baseline `fablex-ids.json` inside the framework checkout (never modified).
    #[arg(long, value_name = "PATH")]
    pub baseline: PathBuf,
    /// Directory containing staged `manifest.json` and `table.shrt`.
    #[arg(long, value_name = "DIR")]
    pub package: PathBuf,
    /// Expected package library identifier (for example `fablex.core`).
    #[arg(long, value_name = "NAME")]
    pub library: String,
    /// Expected lowercase SHA-256 hex digest of `<package>/manifest.json`.
    #[arg(long, value_name = "HEX")]
    pub manifest_sha256: String,
    /// Destination path for the generated candidate `fablex-ids.json` (must not overwrite baseline).
    #[arg(long, value_name = "PATH")]
    pub out_candidate: PathBuf,
    /// Previous release's `manifest.json`, required for releases after release 1.
    #[arg(long, value_name = "PATH")]
    pub parent_manifest: Option<PathBuf>,
    /// Optional client feature requirements JSON checked against the package.
    #[arg(long, value_name = "PATH")]
    pub requirements: Option<PathBuf>,
    /// Optional developer-only `sledgehammer.field-specs/1` JSON sidecar carrying verified
    /// Day-1 `field_offset` owner, value type, and fallback signatures.
    #[arg(long, value_name = "PATH", requires = "field_specs_sha256")]
    pub field_specs: Option<PathBuf>,
    /// Expected lowercase SHA-256 hex digest of `--field-specs`.
    #[arg(long, value_name = "HEX", requires = "field_specs")]
    pub field_specs_sha256: Option<String>,
}

/// Arguments for `fablex bench`.
#[derive(Debug, Clone, Args)]
pub struct BenchArgs {
    /// Bench subcommand.
    #[command(subcommand)]
    pub command: BenchCommand,
}

/// `fablex bench` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum BenchCommand {
    /// Show what stopped working since the last good run on the same game. Exits with 2 when
    /// something did.
    Compare {
        /// `bench-report.json` of the new run.
        report: PathBuf,
        /// Folder that keeps the last good run of each game.
        #[arg(long, value_name = "DIR")]
        history: PathBuf,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Arguments for `fablex observations`.
#[derive(Debug, Clone, Args)]
pub struct ObservationsArgs {
    /// Observations subcommand.
    #[command(subcommand)]
    pub command: ObservationsCommand,
}

/// `fablex observations` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum ObservationsCommand {
    /// Read supported `.bxml`, `.str`, `.slt` and `.zip` members under a game folder and
    /// write a private `sledgehammer.observations/1` exchange outside it.
    Export {
        /// The game folder. Never written to.
        root: PathBuf,
        /// The selected main `.exe`; its SHA-256 is the exchange's build.
        #[arg(long, value_name = "PATH")]
        exe: PathBuf,
        /// Output file. Must be outside the game folder.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// JSON rules naming which BXML tags and attributes carry keys, the content
        /// domain and string-table languages.
        #[arg(long, value_name = "FILE")]
        rules: Option<PathBuf>,
        /// Print the counts-only report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check an exchange file against the pinned schema and print counts.
    Check {
        /// Exchange file.
        file: PathBuf,
        /// Print the counts-only report as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Which mod manager deploys mods (changes what `fablex doctor` can see on disk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModManager {
    /// Work it out from the files on disk.
    Auto,
    /// Mod Organizer 2: mod files only exist inside MO2's virtual folder.
    Mo2,
    /// Vortex: mods are deployed into `FableExtMods/` as links.
    Vortex,
    /// Mods are installed by hand.
    None,
}

/// Arguments for `fablex doctor`.
#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    /// The game folder (the one with the game's `.exe`). Found automatically when run from
    /// `FableExtMods/_bin/` or from the game folder.
    #[arg(long, value_name = "PATH")]
    pub game_dir: Option<PathBuf>,
    /// The `FableExtMods` folder, if it is not inside the game folder.
    #[arg(long, value_name = "PATH")]
    pub mods_dir: Option<PathBuf>,
    /// File name of the game's `.exe`, if the doctor picks the wrong one.
    #[arg(long, value_name = "NAME")]
    pub exe: Option<String>,
    /// Which mod manager deploys your mods.
    #[arg(long, value_enum)]
    pub mod_manager: Option<ModManager>,
    /// Do not hash the game `.exe` (faster; skips the game version check).
    #[arg(long)]
    pub no_hash: bool,
    /// Check without creating missing settings or changing any files.
    #[arg(long, conflicts_with = "reset_asset_strikes")]
    pub read_only: bool,
    /// Clear `_runtime/asset_strikes.json` so suspected assets disabled after repeated crashes
    /// are tried again on the next launch.
    #[arg(long)]
    pub reset_asset_strikes: bool,
    /// Print the report as JSON (for Vortex, MO2 and bug reports).
    #[arg(long)]
    pub json: bool,
    /// Write a privacy-safe bug-report ZIP (redacted doctor report, logs, and lockfile;
    /// strictly excludes `crash.dmp` and scrubs local user profile paths). Optionally pass
    /// a destination `.zip` path; defaults to `<mods_dir>/_runtime/fablex_bug_bundle_<ts>.zip`.
    #[arg(
        long,
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "",
        // The default parser for paths refuses the empty value that a bare `--bundle` stands for.
        value_parser = clap::builder::TypedValueParser::map(
            clap::builder::OsStringValueParser::new(),
            PathBuf::from
        )
    )]
    pub bundle: Option<PathBuf>,
    /// Internal helper used by `Start-FableExt-SafeMode.cmd` to atomically create
    /// `_config/safe_mode_once` without invoking PowerShell.
    #[arg(long, hide = true)]
    pub request_safe_mode: bool,
}

/// Arguments for `fablex dev`.
#[derive(Debug, Clone, Args)]
pub struct DevArgs {
    /// Your mod's folder (with manifest.json). Default: the current folder.
    #[arg(value_name = "MOD_DIR", default_value = ".")]
    pub mod_dir: PathBuf,
    /// The game folder (the one with the game's .exe and `FableExtMods/`). Default: the
    /// `FABLEX_GAME_DIR` environment variable.
    #[arg(long, value_name = "GAME_DIR")]
    pub game: Option<PathBuf>,
    /// Copy, check and set up once, then exit instead of watching.
    #[arg(long)]
    pub once: bool,
    /// Remove the copy from `FableExtMods/` and turn hot reload and the live link off again.
    #[arg(long, conflicts_with = "once")]
    pub stop: bool,
    /// Replace a copy of this mod in `FableExtMods/` that `fablex dev` did not make
    /// (for example one installed from Nexus).
    #[arg(long)]
    pub replace: bool,
    /// How often to look for changes, in milliseconds.
    #[arg(long, default_value_t = 400, value_name = "MS")]
    pub interval_ms: u64,
    /// Emit machine-readable JSON on stdout (single object for `--once`/`--stop`, NDJSON updates when watching).
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex explain`.
#[derive(Debug, Clone, Args)]
pub struct ExplainArgs {
    /// The code, such as `FX-E304` (case does not matter).
    #[arg(required_unless_present = "all")]
    pub code: Option<String>,
    /// List every code.
    #[arg(long)]
    pub all: bool,
    /// Print JSON instead of text.
    #[arg(long)]
    pub json: bool,
    /// Print the Markdown used by the docs' troubleshooting page (with `--all`).
    #[arg(long, requires = "all")]
    pub markdown: bool,
}

/// Arguments for `fablex api`.
#[derive(Debug, Clone, Args)]
pub struct ApiArgs {
    /// A function, callback, class or type name, or part of one (`set_health`,
    /// `fablex.config.get`, `on_tick`, `FablexHookPoint`). Leave out to list everything.
    pub query: Option<String>,
    /// Print JSON instead of text (the whole API when no query is given).
    #[arg(long)]
    pub json: bool,
}

/// Authoring tier for `fablex new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModTier {
    /// Tier 1: declarative `.patch.json` diffs and `assets/` overrides.
    Asset,
    /// Tier 2: sandboxed Lua 5.4 scripts (`scripts/init.lua` + `.luarc.json`).
    Script,
    /// Tier 3: native C-ABI Rust plugin crate + `MockEngineBridge` test template.
    Native,
}

impl ModTier {
    /// Returns the canonical lowercase string label (`asset`, `script`, or `native`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Script => "script",
            Self::Native => "native",
        }
    }
}

/// Language for `fablex new --lang`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModLang {
    /// Lua 5.4 script mod (Tier 2) with editor autocomplete.
    Lua,
    /// Native Rust plugin (Tier 3) built with `cargo build`.
    Rust,
    /// Native C++ plugin (Tier 3) built with CMake.
    Cpp,
}

/// Arguments for `fablex new`.
#[derive(Debug, Clone, Args)]
pub struct NewArgs {
    /// Lowercase mod identifier (`^[a-z0-9][a-z0-9_-]{1,63}$`).
    pub mod_id: String,
    /// Language of the mod: `lua`, `rust` or `cpp`. Picks the tier for you.
    #[arg(long, value_enum)]
    pub lang: Option<ModLang>,
    /// Authoring tier (`asset`, `script` = Lua, `native` = Rust unless `--lang cpp`).
    #[arg(long, value_enum)]
    pub tier: Option<ModTier>,
    /// Parent directory under which `<mod_id>/` will be created (defaults to current directory).
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
    /// For Rust mods, use the extracted Windows SDK or a local FableExt checkout.
    #[arg(long, value_name = "SDK_ROOT")]
    pub sdk_path: Option<PathBuf>,
    /// Emit machine-readable JSON (`fablex.new/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex run`.
#[derive(Debug, Clone, Default, Args)]
pub struct RunArgs {
    /// Mod folders (with manifest.json) or mods folders. Default: the current folder.
    #[arg(value_name = "MOD_OR_MODS_DIR")]
    pub inputs: Vec<PathBuf>,
    /// Frames to run before shutting down.
    #[arg(long, default_value_t = 120)]
    pub frames: u32,
    /// Frame on which `on_world_ready` fires (0 = before the first frame).
    #[arg(long, default_value_t = 1)]
    pub world_ready_frame: u32,
    /// Keep running and hot-reload Lua and config files when you save them.
    #[arg(long)]
    pub watch: bool,
    /// Fail unless some log line contains this text (repeatable). Not with --watch.
    #[arg(long, value_name = "TEXT", conflicts_with = "watch")]
    pub expect: Vec<String>,
    /// Folder with players' `<mod_id>.toml` overrides (default: `_config` next to the mods).
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Also print framework log lines.
    #[arg(long, short)]
    pub verbose: bool,
    /// Print a JSON report on stdout at the end (progress lines go to stderr). Not with --watch.
    #[arg(long, conflicts_with = "watch")]
    pub json: bool,
    /// Optional address-library ID table (`fablex-ids.json`) to seed mock addressing.
    #[arg(long, value_name = "ID_TABLE")]
    pub id_table: Option<PathBuf>,
    /// Deterministic PRNG seed for `math.random` and `--permute`.
    #[arg(long, value_name = "SEED")]
    pub seed: Option<u64>,
    /// Replay a recorded `.fablex-repro` archive.
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    pub repro: Option<PathBuf>,
    /// Record this session into a `.fablex-repro` archive.
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    pub record_repro: Option<PathBuf>,
    /// Run N constrained valid load-order permutations and verify identical final co-save.
    #[arg(long, value_name = "N", conflicts_with = "watch")]
    pub permute: Option<usize>,
    /// Write a mock `fablex.canary-report/1` for rehearsal. It cannot authorize release.
    #[arg(long, value_name = "FILE", conflicts_with = "watch")]
    pub canary_out: Option<PathBuf>,
    /// Optional lowercase 64-hex EXE SHA-256 recorded in `--canary-out`.
    #[arg(long, value_name = "HEX")]
    pub exe_sha256: Option<String>,
    /// Print per-mod tick latency, overrun, and memory profiling summary at session end.
    #[arg(long)]
    pub profile: bool,
    /// Enforce real frame budgets/throttling and fail if any mod overruns or exceeds slow-mod budget.
    #[arg(long)]
    pub enforce_budget: bool,
    /// Run without gameplay functions, like a game build FableExt has not mapped yet.
    #[arg(long, conflicts_with_all = ["repro", "record_repro", "canary_out"])]
    pub no_gameplay: bool,
    /// Save and load once during the session, so `on_save` and `on_load` run.
    #[arg(long, conflicts_with_all = ["repro", "record_repro"])]
    pub save_reload: bool,
    /// Load the mods' save data from this file, if it exists, and save it there at the end.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["watch", "permute", "repro", "record_repro"])]
    pub save_file: Option<PathBuf>,
    /// Do not load native plugins, only Lua and data.
    #[arg(long)]
    pub no_plugins: bool,
}

/// Arguments for `fablex test`.
#[derive(Debug, Clone, Args)]
pub struct TestArgs {
    /// Mod folder (containing `manifest.json`) or `FableExtMods/` directory (defaults to `.`).
    pub path: Option<PathBuf>,
    /// Only run test cases or test files whose name contains this substring.
    #[arg(long, value_name = "TEXT")]
    pub filter: Option<String>,
    /// Folder containing `<mod_id>.toml` config overrides for test runs.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Succeed with exit code 0 when no `tests/*.test.lua` files or matching cases are found.
    #[arg(long)]
    pub allow_empty: bool,
    /// Emit machine-readable JSON (`fablex.test/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex check`.
#[derive(Debug, Clone, Args)]
pub struct CheckArgs {
    /// Path to `FableExtMods/` directory containing `<mod_id>/manifest.json` folders.
    pub mods_dir: PathBuf,
    /// Emit pure JSON (`CheckReport` envelope) on stdout with zero log noise.
    #[arg(long)]
    pub json: bool,
    /// Optional explicit path to `fablex_load_order.json`.
    #[arg(long, value_name = "PATH")]
    pub load_order: Option<PathBuf>,
    /// Active Fable game build version or Steam BuildID (checks `FX-E103` and `when.build_gte`).
    #[arg(long, value_name = "VER")]
    pub game_build: Option<String>,
    /// The game folder (the one with the game's .exe). Compares patches and files in
    /// `assets/` with the game's own files (`FX-W217`, `FX-W218`, `FX-W219`). Changes nothing there.
    #[arg(long, value_name = "GAME_DIR", conflicts_with = "explain_template")]
    pub game: Option<PathBuf>,
    /// Promote warnings (such as `FX-E210`) to non-zero exit failures.
    #[arg(long)]
    pub strict: bool,
    /// Comma-separated capability flags to assume live (for example `bodies.assign`). When
    /// given, each mod's `required_capabilities` is checked (`FX-E111`); the core's own
    /// capabilities are always included.
    #[arg(long, value_name = "LIST")]
    pub capabilities: Option<String>,
    /// What-if for one actor template, with no game running: which body rules match, which
    /// mod wins and why. Prints that instead of the report (still exits non-zero on errors).
    #[arg(long, value_name = "TEMPLATE_ID")]
    pub explain_template: Option<String>,
    /// With `--explain-template`: an actor fact, `name=value` (body_type, species, faction,
    /// age_class, area). Repeatable.
    #[arg(
        long = "explain-fact",
        value_name = "NAME=VALUE",
        requires = "explain_template"
    )]
    pub explain_facts: Vec<String>,
    /// With `--explain-template`: an equipped item, `slot=item_id`. Repeatable.
    #[arg(
        long = "explain-wear",
        value_name = "SLOT=ITEM",
        requires = "explain_template"
    )]
    pub explain_wear: Vec<String>,
    /// With `--explain-template`: the persistent actor ID, so weighted and `chance` picks
    /// resolve to the value the game would choose.
    #[arg(long, value_name = "ID", requires = "explain_template")]
    pub explain_actor_id: Option<u64>,
    /// With `--explain-template`: the save's character seed (default 0).
    #[arg(long, value_name = "SEED", requires = "explain_template")]
    pub explain_seed: Option<u64>,
    /// Shuffle valid load orders N times inside solver constraints and report any patch target
    /// or standing value pipeline seam whose result depends on load order.
    #[arg(long, value_name = "N")]
    pub permute: Option<usize>,
    /// Deterministic RNG seed for `--permute` (defaults to `1`).
    #[arg(long, value_name = "SEED")]
    pub seed: Option<u64>,
}

/// Arguments for `fablex inspect`.
#[derive(Debug, Clone, Args)]
pub struct InspectArgs {
    /// Path to a ForzaTech asset, archive, `.slt` SQLite database, or `.bxml` or `.xml` file.
    pub file_or_archive: PathBuf,
    /// Extract and inspect (or `--trace`) a member path inside a `.zip` archive in memory.
    #[arg(long, value_name = "ARCHIVE_PATH")]
    pub entry: Option<String>,
    /// Trace patch application and per-node provenance transformations on a `.bxml` or `.xml` file.
    #[arg(long)]
    pub trace: bool,
    /// Mods directory containing `<mod_id>/patches/*.patch.json` to apply during `--trace`.
    #[arg(long, value_name = "MODS_DIR")]
    pub patches: Option<PathBuf>,
    /// Compute and display semantic before→after diff (requires `--trace`).
    #[arg(long)]
    pub diff: bool,
    /// Serialize and round-trip verify the patched file to an output file (requires `--trace`).
    #[arg(long, value_name = "OUT")]
    pub write_preview: Option<PathBuf>,
    /// Active Fable game build version or Steam BuildID for `when.build_gte` and `game_build_range` (requires `--trace`).
    #[arg(long, value_name = "VER")]
    pub game_build: Option<String>,
    /// Emit structured JSON output on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex pack`.
#[derive(Debug, Clone, Args)]
pub struct PackArgs {
    /// Path to the mod directory (`<mod_id>/`) to validate and archive.
    pub mod_dir: PathBuf,
    /// Output `.zip` file path (defaults to `<mod_id>.zip` in the current working directory).
    #[arg(long, value_name = "ZIP_PATH")]
    pub out: Option<PathBuf>,
    /// Include valid `fomod/info.xml` and `fomod/ModuleConfig.xml` metadata at archive root.
    #[arg(long)]
    pub fomod: bool,
    /// Emit machine-readable JSON (`fablex.pack/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex codegen`.
#[derive(Debug, Clone, Args)]
pub struct CodegenArgs {
    /// Destination directory for `fablex_sdk.h`, `fablex_api.lua`, `fablex_api.json` and ID catalogues (defaults to `sdk-types`).
    #[arg(long, value_name = "SDK_TYPES_DIR")]
    pub out_dir: Option<PathBuf>,
    /// Address-library ID table used to generate `fablex_ids.{lua,h,rs}` (defaults to `data/addrlib/fablex-ids.json`).
    #[arg(long, value_name = "ID_TABLE")]
    pub id_table: Option<PathBuf>,
    /// Verify existing files match generated output byte-for-byte without writing.
    #[arg(long)]
    pub check: bool,
    /// Emit machine-readable JSON (`fablex.codegen/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex recon`.
#[derive(Debug, Clone, Args)]
pub struct ReconArgs {
    /// Path to `recon_report.json`, `recon.log`, a `FableExtMods/` or logs directory, or a PE32+ `.exe`/`.dll`.
    #[arg(value_name = "REPORT_OR_EXE")]
    pub input: PathBuf,
    /// Emit structured `ReconReport` JSON (`schema_version: 1`) on stdout with zero log noise.
    #[arg(long)]
    pub json: bool,
    /// Survey a game install folder instead: archives, compression and encryption,
    /// `.modelbin` meshes (a parsed sample), middleware DLLs and anti-cheat files.
    /// Read-only; the report holds relative paths and counts only.
    #[arg(long)]
    pub assets: bool,
    /// With --assets: how many `.modelbin` meshes to parse as a sample.
    #[arg(long, default_value_t = 50)]
    pub modelbin_samples: usize,
    /// With --assets: also write the Markdown summary to this file.
    #[arg(long)]
    pub report_md: Option<PathBuf>,
}

/// Arguments for `fablex addrlib`.
#[derive(Debug, Clone, Args)]
pub struct AddrlibArgs {
    /// Address library action.
    #[command(subcommand)]
    pub command: AddrlibCommand,
}

/// `fablex addrlib` actions.
#[derive(Debug, Clone, Subcommand)]
// Parsed once per run, so its size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum AddrlibCommand {
    /// Audit lifecycle IDs and optional canary evidence without writing files. Exits 2 if incomplete.
    Readiness {
        /// Address table or Sledgehammer sync-preview candidate.
        #[arg(long)]
        table: PathBuf,
        /// Exact local executable. Without this, only inventory the table.
        #[arg(long)]
        exe: Option<PathBuf>,
        /// Verify this canary report against the exact table and executable.
        #[arg(long, requires = "exe")]
        report: Option<PathBuf>,
        /// Print fablex.addrlib-readiness/1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Record local readiness and a manually reviewed live canary for one exact build.
    RecordEvidence {
        /// Final candidate table.
        #[arg(long)]
        table: PathBuf,
        /// Local executable, read only.
        #[arg(long)]
        exe: PathBuf,
        /// Live canary for this exact executable and table.
        #[arg(long)]
        report: PathBuf,
        /// JSON counts for independently reviewed trials, including failures.
        #[arg(long)]
        trials: PathBuf,
        /// Confirm manual review of lifecycle semantics and trial outcomes.
        #[arg(long)]
        reviewed_semantics: bool,
        /// New evidence file. Existing files are never overwritten.
        #[arg(long)]
        out: PathBuf,
    },
    /// Check release records for every build in a staged table without loading any EXE.
    VerifyRelease {
        /// Exact table to be packaged.
        #[arg(long)]
        table: PathBuf,
        /// Directory of live canary reports named <exe_sha256>.json.
        #[arg(long)]
        canaries: PathBuf,
        /// Directory of reviewed records named <exe_sha256>.json.
        #[arg(long)]
        evidence: PathBuf,
    },
    /// Print a local, reviewed EXE table preview as JSON. Never installs or writes a table.
    PreviewReview {
        /// Validated baseline ID table.
        #[arg(long)]
        table: PathBuf,
        /// Exact executable reviewed, read only.
        #[arg(long)]
        exe: PathBuf,
        /// Local export-review bundle.
        #[arg(long)]
        bundle: PathBuf,
        /// Original selection, including its exact whitespace.
        #[arg(long)]
        selection: PathBuf,
        /// Original independent decisions for this selection.
        #[arg(long)]
        review: PathBuf,
    },
    /// Validate an ID table file (and optionally check listed function rows against an EXE's `.pdata`).
    Validate {
        /// Path to `fablex-ids.json`.
        table: PathBuf,
        /// Optional game executable: verify every listed `function` row for this build is a real function start (`#297`).
        #[arg(long)]
        exe: Option<PathBuf>,
    },
    /// Resolve every ID against a game EXE on disk and print where each came from.
    Scan {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// Path to the game executable (read locally, never uploaded).
        #[arg(long)]
        exe: PathBuf,
        /// Emit JSON instead of a text summary.
        #[arg(long)]
        json: bool,
    },
    /// Rescan every ID on a new build, diff against the last known build, and
    /// optionally write the updated table. Exits 2 when any ID is broken.
    Regen {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// Path to the game executable (read locally, never uploaded).
        #[arg(long)]
        exe: PathBuf,
        /// Steam depot build ID of the installed game.
        #[arg(long)]
        steam_build_id: Option<u64>,
        /// Game EXE version string.
        #[arg(long, default_value = "")]
        exe_version: String,
        /// Write the updated table back to `--table`.
        #[arg(long)]
        write: bool,
        /// Write the Markdown report here.
        #[arg(long, value_name = "PATH")]
        report_md: Option<PathBuf>,
        /// Write the JSON report here.
        #[arg(long, value_name = "PATH")]
        report_json: Option<PathBuf>,
    },
    /// Add IDs that `sledgehammer-discover library` or `living-world ids` made for one build
    /// to the table, with the recipes that use them. An ID that both have is a check: when
    /// they disagree, it is left as it was. Exits 2 when anything is refused.
    Merge {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// The table with the IDs to add.
        #[arg(long)]
        from: PathBuf,
        /// The game executable that they were made for (read locally, never uploaded).
        #[arg(long)]
        exe: PathBuf,
        /// Write the updated table back to `--table`.
        #[arg(long)]
        write: bool,
    },
    /// Patch day: regenerate for a new build, check every ID, repair broken ones by
    /// comparing with the previous build, and write a paste-safe report. Exits 0 when
    /// nothing needs review, 2 otherwise.
    ///
    /// Give `--old-exe` (a local copy of the previous build's EXE, kept by
    /// scripts/patchday/patch-day.ps1) for real repairs; without it only the shift of
    /// neighbouring IDs is used and nothing is applied automatically.
    Patch {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// The new build's game executable (read locally, never uploaded).
        #[arg(long)]
        exe: PathBuf,
        /// Previous EXE matching a prior table digest. Required for ambiguous Steam IDs.
        #[arg(long)]
        old_exe: Option<PathBuf>,
        /// Steam depot build ID of the new build.
        #[arg(long)]
        steam_build_id: Option<u64>,
        /// New build's EXE version string.
        #[arg(long, default_value = "")]
        exe_version: String,
        /// Apply repairs automatically: `high` (default) or `none`.
        #[arg(long, default_value = "high", value_parser = ["high", "none"])]
        apply: String,
        /// Accept a candidate for an ID: `ID=#N` (candidate number from the report) or,
        /// for function IDs, `ID=0xRVA` (a function on the new build). Repeatable.
        #[arg(long = "accept", value_name = "ID=#N|ID=0xRVA")]
        accept: Vec<String>,
        /// Write the updated table back to `--table`.
        #[arg(long)]
        write: bool,
        /// Write the JSON report here (`schemas/patch_report.schema.json`).
        #[arg(long, value_name = "PATH")]
        report_json: Option<PathBuf>,
        /// Write the Markdown summary here.
        #[arg(long, value_name = "PATH")]
        report_md: Option<PathBuf>,
    },
    /// Rehearse patch repair on two real builds of a game, with no ID table: samples
    /// functions on the old build, finds where they really went, and scores the repair
    /// matcher. Prints counts only (safe to share).
    Drill {
        /// The older build's EXE.
        #[arg(long)]
        old_exe: PathBuf,
        /// The newer build's EXE.
        #[arg(long)]
        new_exe: PathBuf,
        /// Functions to sample.
        #[arg(long, default_value_t = 60)]
        samples: usize,
        /// Also write a local-only rehearsal ID table built on the OLD build (its
        /// offsets recorded), to run scripts/patchday/patch-day.ps1 against. It holds
        /// game strings and bytes: keep it under local/, never commit or upload it.
        #[arg(long, value_name = "PATH")]
        table_out: Option<PathBuf>,
        /// Emit JSON.
        #[arg(long)]
        json: bool,
    },
    /// Write `supported-builds.json` for a published ID table: one row per known
    /// build, so players and `fablex update` can tell whether their game is covered.
    Manifest {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// Output path.
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a `fablex.canary-report/1` file against an ID table: checks
    /// schema, `passed == true`, all four required checks, `table_digest` SHA-256 match, and
    /// `exe_sha256` presence in `table.builds`.
    VerifyCanary {
        /// Path to `fablex-ids.json`.
        #[arg(long)]
        table: PathBuf,
        /// Path to the `fablex.canary-report/1` JSON report.
        #[arg(long)]
        report: PathBuf,
        /// Optional expected lowercase 64-hex executable SHA-256 (e.g. newest build in CI).
        #[arg(long)]
        exe_sha256: Option<String>,
        /// Emit JSON verification output.
        #[arg(long)]
        json: bool,
    },
    /// Verify a detached Ed25519 signature sidecar (`<table_path>.sig`) for an ID table.
    VerifySig {
        /// Path to `fablex-ids.json` (or `fablex-ids.bundled.json`).
        #[arg(long)]
        table: PathBuf,
        /// Optional path to the detached `.sig` file (defaults to `<table_path>.sig`).
        #[arg(long)]
        sig: Option<PathBuf>,
        /// Optional 64-hex Ed25519 public key to verify against (in addition to configured keys).
        #[arg(long)]
        pubkey: Option<String>,
        /// Emit JSON verification output.
        #[arg(long)]
        json: bool,
    },
    /// Write a local-only ID table for a stand-in test game (for the in-game
    /// self-test): its entry point as `selftest.entry_by_offset` (stored offset) and
    /// `selftest.entry_by_signature` (signature scan), and a function that only returns 1
    /// as `selftest.returns_one` when the EXE has one. With `--dll` also the entry point of
    /// a DLL the game loads. The table holds short byte patterns from these files, so it
    /// must stay on this PC: never commit or upload it.
    StandinTable {
        /// Path to the stand-in game's executable (read locally).
        #[arg(long)]
        exe: PathBuf,
        /// A DLL the game loads at start-up (repeatable): the first one that gives a unique
        /// pattern adds `selftest.dll_entry_by_offset` and `selftest.dll_entry_by_signature`.
        #[arg(long = "dll", value_name = "DLL")]
        dlls: Vec<PathBuf>,
        /// Where to write the table (normally `FableExtMods/_bin/fablex-ids.json`).
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the synthetic sample game EXE and ID table (for testing the pipeline
    /// without any game files).
    Sample {
        /// Output directory.
        #[arg(long)]
        out: PathBuf,
        /// Patch level of the sample: 0 (baseline), 1 (moved code), 2 (moved code
        /// and one ambiguous signature).
        #[arg(long, default_value_t = 0)]
        variant: u8,
        /// Write the patch-day pair instead: `patch_old.exe`, `patch_new.exe` and a
        /// table, where the new build breaks signatures the way real patches do.
        #[arg(long)]
        pair: bool,
    },
    /// Find candidate functions in a game EXE and propose signatures for new IDs
    /// (release-day discovery). Reads the EXE on disk; never runs it.
    ///
    /// Give exactly one of --grep, --string, --name, --rva, --data, --globals, --rtti or
    /// --self-check. Output holds
    /// RVAs, the game's own strings and short byte patterns: keep it on this PC, except
    /// for the signatures that go into the ID table pull request.
    Find {
        /// Game executable (read locally).
        #[arg(long)]
        exe: PathBuf,
        /// List strings that contain this text (case-insensitive), with the functions
        /// that reference them.
        #[arg(long, group = "query")]
        grep: Option<String>,
        /// Exact string: show the functions that reference it and propose signatures
        /// for the function when exactly one function references it.
        #[arg(long, group = "query")]
        string: Option<String>,
        /// Name (or hash as `0x...`) that the game itself registers a function under, such
        /// as a script function or console command: propose signatures for that function.
        #[arg(long, group = "query")]
        name: Option<String>,
        /// RVA inside a function (hex, `0x` optional): propose signatures for the
        /// function that contains it.
        #[arg(long, group = "query")]
        rva: Option<String>,
        /// RVA of a global (hex), such as the pointer to the player object: propose signatures
        /// for a `data` ID, from up to two functions that use it.
        #[arg(long, group = "query", value_name = "RVA")]
        data: Option<String>,
        /// RVA inside a function (hex): list the writable globals that the function uses.
        /// Pass one of them to --data.
        #[arg(long, group = "query", value_name = "RVA")]
        globals: Option<String>,
        /// RTTI class (`Player`, `ns::Player` or decorated `.?AVPlayer@@`): list its
        /// vtable slots.
        #[arg(long, group = "query")]
        rtti: Option<String>,
        /// Prove the discovery pipeline on this EXE with N sample strings.
        #[arg(long, group = "query", value_name = "N", num_args = 0..=1, default_missing_value = "20")]
        self_check: Option<usize>,
        /// With --rva pointing at an instruction that reads a field: the field's byte
        /// offset (hex, as the disassembler shows it). Proposes a `field_disp` signature
        /// for a `field_offset` ID instead of function signatures.
        #[arg(long, requires = "rva", value_name = "OFFSET")]
        field: Option<String>,
        /// Another instruction that reads the same field (hex RVA; repeat for more), best in
        /// another function. Adds its signature to the ID, so a wrong match after an update
        /// is refused. Without it, another instruction of the same function is looked for.
        /// Fields that mods can write need two signatures before release.
        #[arg(long, requires = "field", value_name = "RVA")]
        also: Vec<String>,
        /// Owner type stored with --field --emit-id (`Player`, `ns::Player` or decorated).
        #[arg(long, requires = "field")]
        owner: Option<String>,
        /// Value type stored with --field --emit-id: i8, u8, i16, u16, i32, u32, i64, u64,
        /// f32, f64, bool or ptr.
        #[arg(long = "type", requires = "field", value_name = "TYPE")]
        field_type: Option<String>,
        /// Extra anchor strings for --rva (each must be referenced once, from inside
        /// the function).
        #[arg(long = "anchor")]
        anchors: Vec<String>,
        /// Most strings listed by --grep.
        #[arg(long, default_value_t = 40)]
        limit: usize,
        /// Most vtable slots listed by --rtti.
        #[arg(long, default_value_t = 64)]
        slots: u32,
        /// Write the proposed signatures into a table as this ID (with --string, --name,
        /// --rva or --data).
        #[arg(long, requires = "into")]
        emit_id: Option<String>,
        /// Description stored with --emit-id.
        #[arg(long, default_value = "")]
        description: String,
        /// ID table that --emit-id writes to (created if missing). Use a local
        /// candidates file, then copy reviewed entries into data/addrlib.
        #[arg(long)]
        into: Option<PathBuf>,
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// Arguments for `fablex explore`.
#[derive(Debug, Clone, Args)]
pub struct ExploreArgs {
    /// What to show.
    #[command(subcommand)]
    pub command: ExploreCommand,
    /// Explore the built-in mock game (no game files needed).
    #[arg(long, global = true, conflicts_with = "exe")]
    pub mock: bool,
    /// Game executable to read types from (read locally; never run).
    #[arg(long, global = true)]
    pub exe: Option<PathBuf>,
    /// ID table to show IDs from (default: `fablex-ids.json` next to the EXE, if any).
    #[arg(long, global = true)]
    pub table: Option<PathBuf>,
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    pub json: bool,
}

/// `fablex explore` views.
#[derive(Debug, Clone, Subcommand)]
pub enum ExploreCommand {
    /// List types whose name contains FILTER.
    Types {
        /// Case-insensitive name filter.
        #[arg(default_value = "")]
        filter: String,
    },
    /// Show one type: bases, vtable slots, known fields and IDs.
    Type {
        /// Readable (`ns::Player`) or decorated (`.?AVPlayer@ns@@`) name.
        name: String,
    },
    /// List address library IDs whose name contains FILTER, with their state.
    Ids {
        /// Case-insensitive name filter.
        #[arg(default_value = "")]
        filter: String,
    },
    /// Show a live object (mock game only): an address or a data ID such as
    /// `world.player_singleton`.
    Inspect {
        /// `0x...` address or data ID.
        target: String,
    },
}

/// Arguments for `fablex mesh`.
#[derive(Debug, Clone, Args)]
pub struct MeshArgs {
    /// Mesh action.
    #[command(subcommand)]
    pub command: MeshCommand,
}

/// `fablex mesh` actions.
#[derive(Debug, Clone, Subcommand)]
pub enum MeshCommand {
    /// Show what is in one `.modelbin`: bundle version, blob table, metadata tags and,
    /// once a decoder exists for its version, meshes, skeleton and morphs.
    Info {
        /// A `.modelbin` file, or a `.zip` archive with `--entry`.
        file: PathBuf,
        /// Read this member of a `.zip` archive, in memory.
        #[arg(long, value_name = "ARCHIVE_PATH")]
        entry: Option<String>,
        /// Emit JSON (`schemas/mesh_info.schema.json`).
        #[arg(long)]
        json: bool,
    },
    /// Count blob tags, versions and parse failures across a folder. The report holds
    /// statistics only (no file contents, no names, no paths unless `--paths`), so it is
    /// safe to share.
    Survey {
        /// Folder (or single file) to survey. Files stay on this machine.
        dir: PathBuf,
        /// Emit JSON (`schemas/mesh_survey.schema.json`).
        #[arg(long)]
        json: bool,
        /// Also write the JSON report to this file.
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// List every file with its result (paths make the report specific to your install).
        #[arg(long)]
        paths: bool,
        /// Survey every file that starts with 'Grub' magic, not only `.modelbin`.
        #[arg(long)]
        all_grub: bool,
        /// Do not look inside `.zip` archives.
        #[arg(long)]
        no_archives: bool,
        /// Free-text label stored in the report, such as "game 1.2 patch".
        #[arg(long)]
        label: Option<String>,
    },
    /// Compare two `fablex mesh survey --json` reports (two games or two patches).
    SurveyDiff {
        /// First report.
        a: PathBuf,
        /// Second report.
        b: PathBuf,
        /// Emit JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run the mesh lint rules (FX-E220 to FX-E236) on a `.modelbin`, a `.gltf`/`.glb`, a mod
    /// folder, or a `FableExtMods/` folder. `fablex check` runs the same rules on mods.
    Check {
        /// File, mod folder (with `manifest.json`) or mods folder.
        path: PathBuf,
        /// Emit the `fablex check --json` envelope.
        #[arg(long)]
        json: bool,
        /// Body family reference data (JSON from the mapping run) to check fit against.
        #[arg(long, value_name = "PATH")]
        reference: Option<PathBuf>,
        /// Body family the mesh is meant for (checked against `--reference`).
        #[arg(long)]
        family: Option<String>,
        /// Fail on warnings too.
        #[arg(long)]
        strict: bool,
        /// glTF only: sidecar file to use instead of `<name>.fablex.json` next to the glTF.
        #[arg(long, value_name = "PATH")]
        sidecar: Option<PathBuf>,
        /// glTF only: target skeleton (from `fablex mesh export --skeleton-only`).
        #[arg(long, value_name = "PATH")]
        skeleton: Option<PathBuf>,
        /// glTF only: the mod folder the mesh belongs to (for extra bone ids).
        #[arg(long = "mod", value_name = "MOD_DIR")]
        mod_dir: Option<PathBuf>,
    },
    /// Compile a glTF file (and its `<name>.fablex.json` sidecar) into a `.modelbin`. Runs every
    /// check first and writes nothing when one fails. With `--mod`, also declares extra bones in
    /// the mod's `character/extra_bones.json`.
    Build {
        /// The `.gltf` or `.glb` file.
        gltf: PathBuf,
        /// Output file. Default: `<mod>/assets/<sidecar target>`.
        #[arg(short, long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// The mod folder the mesh belongs to.
        #[arg(long = "mod", value_name = "MOD_DIR")]
        mod_dir: Option<PathBuf>,
        /// Sidecar file to use instead of `<name>.fablex.json` next to the glTF.
        #[arg(long, value_name = "PATH")]
        sidecar: Option<PathBuf>,
        /// Target skeleton (from `fablex mesh export --skeleton-only`), overriding the sidecar.
        #[arg(long, value_name = "PATH")]
        skeleton: Option<PathBuf>,
        /// Byte layout to write (see `fablex mesh layouts`). Default: the game's layout.
        #[arg(long)]
        layout: Option<String>,
        /// Also fail on warnings.
        #[arg(long)]
        strict: bool,
        /// Emit JSON: `{ "check": <fablex check envelope>, "build": {...} }`.
        #[arg(long)]
        json: bool,
    },
    /// Convert a `.modelbin` to glTF (for a decodable version), or write its skeleton only, to
    /// skin a new mesh against. The output stays on this machine: never ship game meshes.
    Export {
        /// A `.modelbin` file, or a `.zip` archive with `--entry`.
        file: PathBuf,
        /// Read this member of a `.zip` archive, in memory.
        #[arg(long, value_name = "ARCHIVE_PATH")]
        entry: Option<String>,
        /// Output `.glb` (binary) or `.gltf` (text).
        #[arg(short, long, value_name = "PATH")]
        out: PathBuf,
        /// Write the skeleton only (bones and rest pose, no meshes).
        #[arg(long)]
        skeleton_only: bool,
        /// Emit machine-readable JSON (`fablex.mesh-export/1`) on stdout.
        #[arg(long)]
        json: bool,
    },
    /// List the byte layouts `fablex mesh build --layout` can write.
    Layouts {
        /// Emit JSON.
        #[arg(long)]
        json: bool,
    },
    /// Write a made-up practice character (synthetic test layout) and its reference data into a
    /// folder, to try the whole pipeline with no game files.
    Sample {
        /// Folder to write `sample_body.modelbin` and `sample_body.reference.json` into.
        dir: PathBuf,
    },
}

/// Arguments for `fablex conflicts`.
#[derive(Debug, Clone, Args)]
pub struct ConflictsArgs {
    /// Path to `FableExtMods/` (or game folder containing `FableExtMods/`; defaults to current folder).
    #[arg(value_name = "MODS_DIR")]
    pub mods_dir: Option<PathBuf>,
    /// Optional explicit path to `fablex_load_order.json`.
    #[arg(long, value_name = "PATH")]
    pub load_order: Option<PathBuf>,
    /// Filter conflict output to entries involving a specific `mod_id`.
    #[arg(long = "mod", value_name = "MOD_ID")]
    pub mod_id: Option<String>,
    /// Exit non-zero (1) when any conflict is detected (useful for CI/modpack checks).
    #[arg(long)]
    pub fail_on_conflict: bool,
    /// Emit machine-readable JSON (`fablex.conflicts/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex sync-sdk`.
#[derive(Debug, Clone, Args)]
pub struct SyncSdkArgs {
    /// Path to the mod directory (defaults to current working directory).
    #[arg(value_name = "MOD_DIR")]
    pub dir: Option<PathBuf>,
    /// Always write `.fablex/types/fablex_api.lua` and `fablex_api.json` even if `scripts/` does not exist yet.
    #[arg(long)]
    pub lua: bool,
    /// Always write `include/fablex_sdk.h` and `include/fablex.hpp` even if `include/` does not exist yet.
    #[arg(long)]
    pub native: bool,
    /// Emit machine-readable JSON (`fablex.sync-sdk/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex names`.
#[derive(Debug, Clone, Args)]
pub struct NamesArgs {
    /// Path to the mod directory (defaults to current working directory).
    #[arg(value_name = "MOD_DIR", conflicts_with = "find")]
    pub dir: Option<PathBuf>,
    /// The game folder (the one with the game's .exe). Nothing there is changed.
    #[arg(long, value_name = "GAME_DIR")]
    pub game: PathBuf,
    /// JSON file that says where the game keeps its names. Replaces the built-in list.
    #[arg(long, value_name = "FILE", conflicts_with = "find")]
    pub rules: Option<PathBuf>,
    /// Show where the game's files hold this text instead, to write a rule from it.
    #[arg(long, value_name = "TEXT")]
    pub find: Option<String>,
    /// Emit machine-readable JSON (`fablex.names/1`) on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fablex mcp`.
#[derive(Debug, Clone, Args, Default)]
pub struct McpArgs {
    /// Add tools that act on the running game: run Lua in it, use its console, reload mods. Only
    /// for an assistant you trust with your game session.
    #[arg(long)]
    pub live: bool,
    /// With `--live`: the game folder. Default: the `FABLEX_GAME_DIR` environment variable.
    #[arg(long, value_name = "GAME_DIR", requires = "live")]
    pub game: Option<PathBuf>,
}

/// Arguments for `fablex live`.
#[derive(Debug, Clone, Args)]
pub struct LiveArgs {
    /// The game folder. Default: the `FABLEX_GAME_DIR` environment variable, then the current
    /// folder.
    #[arg(long, value_name = "GAME_DIR", global = true)]
    pub game: Option<PathBuf>,
    /// Print each result or event as one line of JSON.
    #[arg(long, global = true)]
    pub json: bool,
    /// What to do.
    #[command(subcommand)]
    pub command: LiveCommand,
}

/// `fablex live` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum LiveCommand {
    /// Show the frame number and the loaded Lua mods.
    Status,
    /// Run Lua and print its value. `-` reads the code from stdin.
    Lua {
        /// An expression, or lines that end with `return`.
        code: String,
        /// Run inside this mod, with its globals.
        #[arg(long = "mod", value_name = "MOD_ID")]
        mod_id: Option<String>,
    },
    /// Run a line of the in-game console, such as `perf`.
    Console {
        /// The line.
        #[arg(required = true, trailing_var_arg = true)]
        line: Vec<String>,
    },
    /// Follow the mods' log lines and errors until the game closes.
    Log {
        /// Only this mod.
        #[arg(long = "mod", value_name = "MOD_ID")]
        mod_id: Option<String>,
        /// Lowest level to show: `trace`, `debug`, `info`, `warn` or `error`.
        #[arg(long, default_value = "trace")]
        level: String,
        /// Start with what the mods logged since the game started.
        #[arg(long)]
        history: bool,
    },
    /// Print the value of some Lua code now and whenever it changes.
    Watch {
        /// The code.
        code: String,
        /// Run inside this mod, with its globals.
        #[arg(long = "mod", value_name = "MOD_ID")]
        mod_id: Option<String>,
        /// Shortest time between two looks. 0 looks at every frame.
        #[arg(long, default_value_t = 100, value_name = "MS")]
        every_ms: u64,
        /// Stop after this many values.
        #[arg(long, value_name = "N")]
        changes: Option<u64>,
    },
    /// Wait until some Lua code gives something other than `false` or `nil`, and print it.
    Wait {
        /// The code.
        code: String,
        /// Run inside this mod, with its globals.
        #[arg(long = "mod", value_name = "MOD_ID")]
        mod_id: Option<String>,
        /// Give up after this many seconds.
        #[arg(long, default_value_t = 30, value_name = "SECONDS")]
        timeout: u64,
    },
    /// Reload a mod's Lua scripts from disk.
    Reload {
        /// The mod.
        #[arg(value_name = "MOD_ID")]
        mod_id: String,
    },
}
