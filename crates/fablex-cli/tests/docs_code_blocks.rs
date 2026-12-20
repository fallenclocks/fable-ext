//! Checks the code blocks in the docs against the tools, so hand-written pages cannot drift.
//!
//! Every fenced `lua`, `json` and `toml` block under `docs/src/content/docs` is checked:
//!
//! - **Lua** must parse as Lua 5.4, and every `fablex.a.b` name it uses must exist in the LuaLS
//!   stubs (`sdk-types/fablex_api.lua`). `fablex` is a global; `require("fablex")` is refused.
//! - **JSON** must parse. A block with `"schema_version"` and `"target"` is a patch and must pass
//!   `patch.schema.json`. A block with `"mod_id"` is a manifest: with `"schema_version"` it must
//!   pass `manifest.schema.json`; without, it is an excerpt and its keys must be manifest fields
//!   (and pass the schema once the required fields are filled in).
//!   A block with `"items"` or `"extend"` is a content file and must pass `content.schema.json`.
//! - **TOML** must parse. A block with `[[settings]]` or `[[pages]]` must pass `config_ui.schema.json`.
//! - **Rust**: a block with `impl FablexPlugin` is a whole plugin, and its page must be one of the
//!   pages `fablex-cli` compiles as doctests (`docs_pages` in `crates/fablex-cli/src/lib.rs`).
//!   In every Rust block, `host.name(...)` and `api.name(...)` must be `fablex-sdk` methods.
//! - **C / C++** must compile against `sdk-types` (syntax only) when a C compiler is on `PATH`:
//!   a `c` block as both `-std=c11` and `-std=c++17`, a `cpp` block (which may use the C++
//!   wrapper `fablex.hpp`) as `-std=c++17` only.
//!
//! A block that is deliberately partial or pseudo-code opts out with `nocheck` after the
//! language: ```` ```lua nocheck ````.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fablex_cli::schemas::{SchemaKind, SchemaSuite};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Block {
    file: String,
    line: usize,
    lang: String,
    code: String,
}

impl Block {
    fn at(&self) -> String {
        format!("{}:{} ({})", self.file, self.line, self.lang)
    }
}

/// Fenced blocks of every `.md` / `.mdx` page, skipping `nocheck` ones.
fn doc_blocks() -> Vec<Block> {
    let docs = repo_root().join("docs/src/content/docs");
    let mut files = Vec::new();
    collect(&docs, &mut files);
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let rel = path
            .strip_prefix(&docs)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mut lines = text.lines().enumerate();
        while let Some((idx, line)) = lines.next() {
            let trimmed = line.trim_start();
            let Some(info) = trimmed.strip_prefix("```") else {
                continue;
            };
            let indent = line.len() - trimmed.len();
            let mut words = info.split_whitespace();
            let lang = words.next().unwrap_or("").to_owned();
            let skip = words.any(|w| w == "nocheck");
            let mut code = String::new();
            for (_, body) in lines.by_ref() {
                if body.trim_start().starts_with("```") {
                    break;
                }
                code.push_str(body.get(indent..).unwrap_or(body.trim_start()));
                code.push('\n');
            }
            if !skip
                && matches!(
                    lang.as_str(),
                    "lua" | "json" | "toml" | "rust" | "c" | "cpp"
                )
            {
                out.push(Block {
                    file: rel.clone(),
                    line: idx + 1,
                    lang,
                    code,
                });
            }
        }
    }
    out
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("md" | "mdx")
        ) {
            out.push(path);
        }
    }
}

/// The `fablex.*` API as the stubs declare it: class name -> member name -> member type
/// (`Some(class)` for a field whose type is another class, `None` for a function or value).
struct Api {
    classes: BTreeMap<String, BTreeMap<String, Option<String>>>,
    /// `(class, function)` -> the class its first `---@return` names, when it is a class.
    returns: BTreeMap<(String, String), String>,
}

impl Api {
    fn from_stubs() -> Self {
        let stubs = fs::read_to_string(repo_root().join("sdk-types/fablex_api.lua")).unwrap();
        let mut classes: BTreeMap<String, BTreeMap<String, Option<String>>> = BTreeMap::new();
        let mut returns = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut last_return: Option<String> = None;
        for line in stubs.lines() {
            if let Some(ty) = line.strip_prefix("---@return ") {
                let ty = ty.split_whitespace().next().unwrap_or("");
                last_return = Some(ty.trim_end_matches('?').to_owned());
            }
            if let Some(name) = line.strip_prefix("---@class ") {
                let name = name.split_whitespace().next().unwrap().to_owned();
                classes.entry(name.clone()).or_default();
                current = Some(name);
            } else if let Some(field) = line.strip_prefix("---@field ") {
                if let Some(class) = &current {
                    let mut parts = field.split_whitespace();
                    let name = parts.next().unwrap().trim_end_matches('?').to_owned();
                    let ty = parts.next().unwrap_or("").trim_end_matches('?').to_owned();
                    classes.get_mut(class).unwrap().insert(name, Some(ty));
                }
            } else if !line.starts_with("---") {
                current = None;
                if !line.starts_with("function ") {
                    last_return = None;
                }
                if let Some(rest) = line.strip_prefix("function ") {
                    let head = rest.split('(').next().unwrap();
                    if let Some((owner, name)) = head.split_once(['.', ':']) {
                        let owner = if owner == "fablex" {
                            "FablexApi"
                        } else {
                            owner
                        };
                        if let Some(ty) = last_return.take() {
                            returns.insert((owner.to_owned(), name.to_owned()), ty);
                        }
                        classes
                            .entry(owner.to_owned())
                            .or_default()
                            .insert(name.to_owned(), None);
                    }
                } else if let Some((lhs, rhs)) = line.split_once(" = ") {
                    if let Some(field) = lhs.strip_prefix("fablex.") {
                        if !field.contains('.') && rhs.starts_with("Fablex") {
                            classes
                                .entry("FablexApi".to_owned())
                                .or_default()
                                .insert(field.to_owned(), Some(rhs.trim().to_owned()));
                        }
                    }
                }
            }
        }
        Self { classes, returns }
    }

    /// The class a call to `chain` returns, if the stubs say it returns one.
    fn return_class(&self, chain: &str) -> Option<String> {
        let segs: Vec<&str> = chain.split(['.', ':']).skip(1).collect();
        let (last, middle) = segs.split_last()?;
        let mut class = "FablexApi".to_owned();
        for seg in middle {
            match self.classes.get(&class)?.get(*seg)? {
                Some(ty) if self.classes.contains_key(ty) => class = ty.clone(),
                _ => return None,
            }
        }
        let ty = self.returns.get(&(class, (*last).to_owned()))?;
        self.classes.contains_key(ty).then(|| ty.clone())
    }

    /// `Ok` when `chain` (`fablex.a.b...`) names something the stubs declare. Segments after a
    /// function or a non-class value are not checked.
    fn resolve(&self, chain: &str) -> Result<(), String> {
        self.resolve_from("FablexApi", chain)
    }

    /// Like [`Self::resolve`], with the chain's first name standing for an instance of `class`.
    /// A trailing `()` means the chain is called, which a table cannot be.
    fn resolve_from(&self, class: &str, chain: &str) -> Result<(), String> {
        let (chain, called) = match chain.strip_suffix("()") {
            Some(c) => (c, true),
            None => (chain, false),
        };
        let mut class = class.to_owned();
        let segs: Vec<&str> = chain.split(['.', ':']).skip(1).collect();
        for (i, seg) in segs.iter().enumerate() {
            let members = self
                .classes
                .get(&class)
                .ok_or_else(|| format!("class {class} missing"))?;
            match members.get(*seg) {
                None => return Err(format!("`{seg}` is not declared on {class}")),
                Some(Some(ty)) if self.classes.contains_key(ty) => {
                    if called && i + 1 == segs.len() {
                        return Err(format!("`{seg}` is a table ({ty}), not a function"));
                    }
                    class = ty.clone();
                }
                Some(_) => return Ok(()),
            }
        }
        Ok(())
    }

    /// The class a field chain (`fablex.domains.world`) holds, if it is one.
    fn field_class(&self, chain: &str) -> Option<String> {
        let mut class = "FablexApi".to_owned();
        for seg in chain.split('.').skip(1) {
            match self.classes.get(&class)?.get(seg)? {
                Some(ty) if self.classes.contains_key(ty) => class = ty.clone(),
                _ => return None,
            }
        }
        Some(class)
    }
}

/// `fablex.a.b` chains in Lua source, outside comments and strings.
fn fablex_chains(source: &str) -> Vec<String> {
    chains_rooted_at(source, "fablex")
}

/// `root.a.b` chains in Lua source, outside comments and strings.
fn chains_rooted_at(source: &str, root: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in strip_comments_and_strings(source).lines() {
        let bytes = line.as_bytes();
        let mut i = 0;
        while let Some(pos) = line[i..].find(root) {
            let start = i + pos;
            let before_ok = start == 0 || {
                let b = bytes[start - 1];
                !(b == b'_' || b == b'.' || b.is_ascii_alphanumeric())
            };
            let mut end = start + root.len();
            while end < bytes.len()
                && (bytes[end] == b'_'
                    || bytes[end] == b'.'
                    || bytes[end] == b':'
                    || bytes[end].is_ascii_alphanumeric())
            {
                end += 1;
            }
            let chain = line[start..end].trim_end_matches(['.', ':']);
            let called = line[end..].trim_start().starts_with('(');
            if before_ok
                && chain.len() > root.len()
                && b".:".contains(&chain.as_bytes()[root.len()])
            {
                out.push(if called {
                    format!("{chain}()")
                } else {
                    chain.to_owned()
                });
            }
            i = end.max(start + 1);
        }
    }
    out
}

/// Blanks out comments and string literals (keeping newlines) so names inside them are ignored.
fn strip_comments_and_strings(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"--[[") || b[i..].starts_with(b"[[") {
            let close = src[i..].find("]]").map_or(b.len(), |p| i + p + 2);
            out.extend(
                src[i..close]
                    .chars()
                    .map(|c| if c == '\n' { '\n' } else { ' ' }),
            );
            i = close;
        } else if b[i..].starts_with(b"--") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            i += 1;
            while i < b.len() && b[i] != q && b[i] != b'\n' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            out.push_str("\"\"");
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn check_lua(block: &Block, api: &Api, problems: &mut Vec<String>) {
    if let Err(diag) = fablex_script::check_lua_syntax(&block.code, &block.file, "docs") {
        problems.push(format!("{}: {}", block.at(), diag.why));
        return;
    }
    if block.code.contains("require(\"fablex\")") || block.code.contains("require('fablex')") {
        problems.push(format!(
            "{}: `fablex` is a global; drop `require(\"fablex\")`",
            block.at()
        ));
    }
    for chain in fablex_chains(&block.code) {
        if let Err(why) = api.resolve(&chain) {
            problems.push(format!("{}: `{chain}`: {why}", block.at()));
        }
    }
    // `local world = fablex.domains.world()`: check `world.x` against the returned class too.
    for (alias, class) in typed_locals(&block.code, api) {
        for chain in chains_rooted_at(&block.code, &alias) {
            if let Err(why) = api.resolve_from(&class, &chain) {
                problems.push(format!("{}: `{chain}`: {why}", block.at()));
            }
        }
    }
}

/// Locals assigned straight from a `fablex.*` call whose stub returns a class.
fn typed_locals(source: &str, api: &Api) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in strip_comments_and_strings(source).lines() {
        let Some(rest) = line.trim_start().strip_prefix("local ") else {
            continue;
        };
        let Some((name, rhs)) = rest.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let rhs = rhs.trim_start();
        if !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
            || !rhs.starts_with("fablex.")
        {
            continue;
        }
        let target = rhs
            .split(|c: char| !(c == '_' || c == '.' || c.is_ascii_alphanumeric()))
            .next()
            .unwrap_or("");
        let called = rhs[target.len()..].trim_start().starts_with('(');
        let class = if called {
            api.return_class(target)
        } else {
            api.field_class(target)
        };
        if let Some(class) = class {
            out.push((name.to_owned(), class));
        }
    }
    out
}

/// Fields a manifest excerpt can leave out; filled in to validate the rest against the schema.
fn fill_manifest_excerpt(mut obj: serde_json::Map<String, Value>) -> Value {
    for (k, v) in [
        ("schema_version", Value::from(1)),
        ("name", Value::from("Example")),
        ("version", Value::from("1.0.0")),
        (
            "abi_version",
            Value::from(format!(
                "{}.{}",
                fablex_abi::FABLEX_ABI_MAJOR,
                fablex_abi::FABLEX_ABI_MINOR
            )),
        ),
    ] {
        obj.entry(k).or_insert(v);
    }
    Value::Object(obj)
}

fn check_json(block: &Block, schemas: &SchemaSuite, problems: &mut Vec<String>) {
    let value: Value = match serde_json::from_str(&block.code) {
        Ok(v) => v,
        Err(e) => {
            problems.push(format!("{}: not valid JSON: {e}", block.at()));
            return;
        }
    };
    let Some(obj) = value.as_object() else {
        return;
    };
    if let Some(abi) = obj.get("abi_version").and_then(Value::as_str) {
        let current = format!(
            "{}.{}",
            fablex_abi::FABLEX_ABI_MAJOR,
            fablex_abi::FABLEX_ABI_MINOR
        );
        if abi != current {
            problems.push(format!(
                "{}: abi_version \"{abi}\" is not the current ABI \"{current}\" (FX-E108)",
                block.at()
            ));
        }
    }
    let errors = if obj.contains_key("schema_version") && obj.contains_key("target") {
        schemas.validate(SchemaKind::Patch, &value)
    } else if obj.contains_key("mod_id") && obj.contains_key("schema_version") {
        schemas.validate(SchemaKind::Manifest, &value)
    } else if obj.contains_key("mod_id") {
        schemas.validate(SchemaKind::Manifest, &fill_manifest_excerpt(obj.clone()))
    } else if obj.contains_key("items") || obj.contains_key("extend") {
        schemas.validate(SchemaKind::Content, &value)
    } else {
        return;
    };
    for e in errors {
        problems.push(format!("{}: {e}", block.at()));
    }
}

fn check_toml(block: &Block, schemas: &SchemaSuite, problems: &mut Vec<String>) {
    let table: toml::Table = match toml::from_str(&block.code) {
        Ok(t) => t,
        Err(e) => {
            problems.push(format!("{}: not valid TOML: {e}", block.at()));
            return;
        }
    };
    if table.contains_key("schema_version")
        && (table.contains_key("settings") || table.contains_key("pages"))
    {
        let value = serde_json::to_value(&table).unwrap();
        for e in schemas.validate(SchemaKind::ConfigUi, &value) {
            problems.push(format!("{}: config.ui.toml: {e}", block.at()));
        }
    }
}

/// Docs pages that `fablex-cli` compiles as doctests.
fn doctested_pages() -> Vec<String> {
    let lib = fs::read_to_string(repo_root().join("crates/fablex-cli/src/lib.rs")).unwrap();
    lib.lines()
        .filter_map(|l| l.split("docs/src/content/docs/").nth(1))
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}

/// Every `pub fn` name in `fablex-sdk`.
fn sdk_methods() -> std::collections::BTreeSet<String> {
    let mut files = Vec::new();
    collect_rs(&repo_root().join("crates/fablex-sdk/src"), &mut files);
    let mut out = std::collections::BTreeSet::new();
    for f in files {
        let text = fs::read_to_string(f).unwrap();
        for line in text.lines() {
            let t = line.trim_start();
            let rest = t
                .strip_prefix("pub fn ")
                .or_else(|| t.strip_prefix("pub unsafe fn "))
                .or_else(|| t.strip_prefix("pub const fn "));
            if let Some(rest) = rest {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                out.insert(name);
            }
        }
    }
    out
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `host.name(` / `api.name(` calls in a Rust block.
fn host_calls(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    for recv in ["host.", "api."] {
        let mut rest = code;
        while let Some(at) = rest.find(recv) {
            let before = rest[..at].chars().last();
            rest = &rest[at + recv.len()..];
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                continue;
            }
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let after = rest[name.len()..].trim_start();
            if !name.is_empty() && (after.starts_with('(') || after.starts_with("::<")) {
                out.push(name);
            }
        }
    }
    out
}

fn check_rust(
    block: &Block,
    doctested: &[String],
    methods: &std::collections::BTreeSet<String>,
    problems: &mut Vec<String>,
) {
    if block.code.contains("impl FablexPlugin") && !doctested.contains(&block.file) {
        problems.push(format!(
            "{}: a whole plugin example must compile: add the page to `docs_pages` in \
             crates/fablex-cli/src/lib.rs",
            block.at()
        ));
    }
    for name in host_calls(&block.code) {
        if !methods.contains(&name) {
            problems.push(format!(
                "{}: `{name}` is not a fablex-sdk method",
                block.at()
            ));
        }
    }
}

/// A C compiler on `PATH` (`cc`, `gcc` or `clang`) and its C++ counterpart.
fn c_compilers() -> Option<(&'static str, &'static str)> {
    let works = |cmd: &str| {
        std::process::Command::new(cmd)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    };
    [("gcc", "g++"), ("clang", "clang++"), ("cc", "c++")]
        .into_iter()
        .find(|(c, cxx)| works(c) && works(cxx))
}

fn check_c(block: &Block, compilers: (&str, &str), problems: &mut Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let include = repo_root().join("sdk-types");
    let c11 = (compilers.0, "c11", "c");
    let cxx17 = (compilers.1, "c++17", "cpp");
    let modes: &[(&str, &str, &str)] = if block.lang == "cpp" {
        &[cxx17]
    } else {
        &[c11, cxx17]
    };
    for &(compiler, std, ext) in modes {
        let src = dir.path().join(format!("block.{ext}"));
        fs::write(&src, &block.code).unwrap();
        let out = std::process::Command::new(compiler)
            .arg("-fsyntax-only")
            .arg(format!("-std={std}"))
            .arg("-I")
            .arg(&include)
            .arg(&src)
            .output()
            .unwrap();
        if !out.status.success() {
            problems.push(format!(
                "{}: does not compile as {std}:\n{}",
                block.at(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
}

#[test]
fn docs_code_blocks_match_the_tools() {
    let api = Api::from_stubs();
    let schemas = SchemaSuite::compile().unwrap();
    let blocks = doc_blocks();
    assert!(
        blocks.iter().filter(|b| b.lang == "lua").count() >= 10,
        "found too few Lua blocks; is the docs path right?"
    );
    let doctested = doctested_pages();
    assert!(
        !doctested.is_empty(),
        "found no doctested pages in fablex-cli"
    );
    let methods = sdk_methods();
    let compilers = c_compilers();
    if compilers.is_none() {
        eprintln!("no C compiler on PATH: C and C++ docs blocks are not compiled");
    }
    let mut problems = Vec::new();
    for block in &blocks {
        match block.lang.as_str() {
            "lua" => check_lua(block, &api, &mut problems),
            "json" => check_json(block, &schemas, &mut problems),
            "rust" => check_rust(block, &doctested, &methods, &mut problems),
            "c" | "cpp" => {
                if let Some(c) = compilers {
                    check_c(block, c, &mut problems);
                }
            }
            _ => check_toml(block, &schemas, &mut problems),
        }
    }
    assert!(
        problems.is_empty(),
        "{} docs code block problem(s). Fix the block, or mark a deliberately partial one \
         with `nocheck` after the language (```lua nocheck):\n  {}",
        problems.len(),
        problems.join("\n  ")
    );
}

#[test]
fn checker_catches_known_mistakes() {
    let api = Api::from_stubs();
    assert!(api.resolve("fablex.config.get_all").is_ok());
    assert!(api.resolve("fablex.player.set_health").is_ok());
    assert!(api.resolve("fablex.domains.world").is_ok());
    assert!(api.resolve("fablex.has").is_ok());
    assert!(api.resolve("fablex.config.load").is_err());
    assert!(api.resolve("fablex.on_world_ready").is_err());
    assert!(api.resolve("fablex.domains.world()").is_err());
    assert_eq!(
        api.return_class("fablex.cosave.actor").as_deref(),
        Some("FablexActorCoSave")
    );
    let mut problems = Vec::new();
    let aliased = Block {
        file: "x.md".into(),
        line: 1,
        lang: "lua".into(),
        code: "local w = fablex.domains.world\nw.on_quest_stage(function() end)\nw.on_quest_stage_changed()\n".into(),
    };
    check_lua(&aliased, &api, &mut problems);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("on_quest_stage_changed"));

    let chains = fablex_chains(
        "-- fablex.nope()\nlocal s = \"fablex.nope\"\nlocal v = fablex.config.get('a')\nmy_fablex.x = 1\n",
    );
    assert_eq!(chains, vec!["fablex.config.get()".to_owned()]);

    let schemas = SchemaSuite::compile().unwrap();
    problems.clear();
    let bad = Block {
        file: "x.md".into(),
        line: 1,
        lang: "json".into(),
        code: r#"{"mod_id": "demo", "abi_version": "1.0"}"#.into(),
    };
    check_json(&bad, &schemas, &mut problems);
    assert_eq!(problems.len(), 1, "{problems:?}");

    let typo = Block {
        file: "x.md".into(),
        line: 1,
        lang: "json".into(),
        code: r#"{"mod_id": "demo", "requires_idz": []}"#.into(),
    };
    problems.clear();
    check_json(&typo, &schemas, &mut problems);
    assert_eq!(problems.len(), 1, "{problems:?}");

    // The old cookbook plugin: wrong method name, and a whole plugin on an untested page.
    let methods = sdk_methods();
    assert!(methods.contains("keep") && methods.contains("hook_install"));
    let stale = Block {
        file: "cookbook/old.md".into(),
        line: 1,
        lang: "rust".into(),
        code: "impl FablexPlugin for P {\n fn on_register(&mut self, host: &HostApi) {\n host.log_info(\"x\")?; let a = myhost.log_info(); } }\n".into(),
    };
    problems.clear();
    check_rust(&stale, &doctested_pages(), &methods, &mut problems);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[1].contains("log_info"));

    if let Some(c) = c_compilers() {
        let fragment = Block {
            file: "x.md".into(),
            line: 1,
            lang: "c".into(),
            code: "#include \"fablex_sdk.h\"\nif (host->log) { }\n".into(),
        };
        problems.clear();
        check_c(&fragment, c, &mut problems);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }
}

/// The `FablexHostApi` line in the ABI reference names every function pointer in the header.
#[test]
fn abi_reference_lists_every_host_function() {
    let header = fs::read_to_string(repo_root().join("sdk-types/fablex_sdk.h")).unwrap();
    let start = header.find("typedef struct FablexHostApi {").unwrap();
    let end = start + header[start..].find("} FablexHostApi;").unwrap();
    let fields: Vec<&str> = header[start..end]
        .split("(*")
        .skip(1)
        .map(|rest| rest.split(')').next().unwrap())
        .collect();
    assert!(fields.len() >= 19, "parsed too few fields: {fields:?}");
    let page =
        fs::read_to_string(repo_root().join("docs/src/content/docs/reference/abi-sdk-lua.md"))
            .unwrap();
    let line = page
        .lines()
        .find(|l| l.contains("`FablexHostApi`:"))
        .expect("abi-sdk-lua.md has a `FablexHostApi`: line");
    let missing: Vec<&&str> = fields
        .iter()
        .filter(|f| !line.contains(&format!("`{f}`")) && !line.contains(&format!("`{f}(")))
        .collect();
    assert!(
        missing.is_empty(),
        "reference/abi-sdk-lua.md does not list these FablexHostApi functions: {missing:?}"
    );
}
