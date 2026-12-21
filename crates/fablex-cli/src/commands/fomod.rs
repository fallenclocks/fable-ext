//! Declarative `fomod.toml` compiler for `fablex pack`.
//!
//! Mod authors can describe multi-step FOMOD installers in a clean, readable `fomod.toml` file
//! at the root of their mod instead of writing FOMOD XML by hand. `fablex pack` validates every
//! referenced source path, rejects traversal/absolute paths, and compiles `fomod/info.xml` and
//! `fomod/ModuleConfig.xml` with strict UTF-8 XML escaping.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use fablex_scene::ModManifest;
use serde::Deserialize;

/// Filename recognized in a mod root for declarative FOMOD compilation.
pub const FOMOD_TOML_FILE_NAME: &str = "fomod.toml";

/// Parsed `fomod.toml` document.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodSpec {
    /// Optional installer metadata overriding `manifest.json`.
    #[serde(default)]
    pub info: FomodInfoSpec,
    /// Optional files always installed regardless of user selections.
    #[serde(default)]
    pub required_files: Vec<FomodFileMapping>,
    /// Ordered wizard pages presented by Vortex / MO2.
    #[serde(default)]
    pub steps: Vec<FomodStepSpec>,
    /// Optional files installed conditionally when flag combinations match.
    #[serde(default)]
    pub conditional_files: Vec<FomodConditionalInstall>,
}

/// `[info]` section of `fomod.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodInfoSpec {
    /// Display name shown in the FOMOD wizard (defaults to `manifest.name`).
    pub name: Option<String>,
    /// Author shown in `info.xml` (defaults to `manifest.author`).
    pub author: Option<String>,
    /// Version shown in `info.xml` (defaults to `manifest.version`).
    pub version: Option<String>,
    /// Optional website URL (defaults to `manifest.homepage`).
    pub website: Option<String>,
    /// Description shown in `info.xml` (defaults to `manifest.description`).
    pub description: Option<String>,
    /// Optional banner image path inside the archive (`<moduleImage path="..."/>`).
    pub image: Option<String>,
}

/// One installer page (`[[steps]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodStepSpec {
    /// Step title shown at the top of the wizard page.
    pub name: String,
    /// Optional visibility condition (`flag = "value"`).
    #[serde(default)]
    pub visible_when: BTreeMap<String, String>,
    /// Groups of options displayed on this page.
    #[serde(default)]
    pub groups: Vec<FomodGroupSpec>,
}

/// One option group (`[[steps.groups]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodGroupSpec {
    /// Group heading.
    pub name: String,
    /// FOMOD group selection mode (`SelectExactlyOne`, `SelectAtMostOne`, `SelectAtLeastOne`,
    /// `SelectAny`, `SelectAll`).
    #[serde(rename = "type", default = "default_group_type")]
    pub group_type: String,
    /// Options inside this group.
    #[serde(default)]
    pub options: Vec<FomodOptionSpec>,
}

fn default_group_type() -> String {
    "SelectExactlyOne".to_owned()
}

/// One selectable option (`[[steps.groups.options]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodOptionSpec {
    /// Option label.
    pub name: String,
    /// Option description shown in the installer pane.
    #[serde(default)]
    pub description: String,
    /// Optional preview image relative to the mod folder.
    pub image: Option<String>,
    /// FOMOD type descriptor (`Optional`, `Recommended`, `Required`, `NotUsable`, `CouldBeUsable`).
    #[serde(rename = "type", default = "default_option_type")]
    pub option_type: String,
    /// Files or folders copied when this option is selected.
    #[serde(default)]
    pub files: Vec<FomodFileMapping>,
    /// Condition flags set when this option is selected.
    #[serde(default)]
    pub flags: BTreeMap<String, String>,
}

fn default_option_type() -> String {
    "Optional".to_owned()
}

/// One file or folder mapping inside `required_files`, an option, or `conditional_files`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodFileMapping {
    /// Path relative to the mod folder (compiled inside the zip under `<mod_id>/<source>`).
    pub source: String,
    /// Destination path relative to `FableExtMods/` (defaults to `<mod_id>/<source>`).
    pub destination: Option<String>,
    /// FOMOD priority (default `0`).
    #[serde(default)]
    pub priority: i32,
    /// Explicit folder flag; when omitted, inferred from the filesystem (`source.is_dir()`).
    pub is_folder: Option<bool>,
}

/// One conditional install rule (`[[conditional_files]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FomodConditionalInstall {
    /// Flag conditions that must all match (`AND`).
    pub when: BTreeMap<String, String>,
    /// Files or folders installed when `when` matches.
    #[serde(default)]
    pub files: Vec<FomodFileMapping>,
}

/// Compiled FOMOD XML documents ready to embed in the ZIP archive.
#[derive(Debug, Clone)]
pub struct CompiledFomod {
    /// UTF-8 XML for `fomod/info.xml`.
    pub info_xml: String,
    /// UTF-8 XML for `fomod/ModuleConfig.xml`.
    pub module_config_xml: String,
}

const VALID_GROUP_TYPES: &[&str] = &[
    "SelectExactlyOne",
    "SelectAtMostOne",
    "SelectAtLeastOne",
    "SelectAny",
    "SelectAll",
];

const VALID_OPTION_TYPES: &[&str] = &[
    "Optional",
    "Recommended",
    "Required",
    "NotUsable",
    "CouldBeUsable",
];

/// Parses, validates, and compiles `fomod.toml` text for a mod rooted at `mod_dir`.
pub fn compile_fomod_toml(
    raw_toml: &str,
    mod_dir: &Path,
    manifest: &ModManifest,
) -> Result<CompiledFomod, String> {
    let spec: FomodSpec =
        toml::from_str(raw_toml).map_err(|e| format!("invalid {FOMOD_TOML_FILE_NAME}: {e}"))?;
    validate_spec(&spec, mod_dir)?;

    let info_xml = render_info_xml(&spec.info, manifest);
    let module_config_xml = render_module_config_xml(&spec, mod_dir, manifest)?;
    Ok(CompiledFomod {
        info_xml,
        module_config_xml,
    })
}

fn validate_rel_path(field: &str, raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err(format!("{FOMOD_TOML_FILE_NAME}: {field} must not be empty"));
    }
    if raw.contains('\0') {
        return Err(format!("{FOMOD_TOML_FILE_NAME}: {field} contains NUL byte"));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!(
            "{FOMOD_TOML_FILE_NAME}: {field} '{raw}' must be a relative path"
        ));
    }
    let path = Path::new(&normalized);
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{FOMOD_TOML_FILE_NAME}: {field} '{raw}' escapes the mod directory"
                ));
            }
        }
    }
    Ok(normalized.trim_start_matches("./").to_owned())
}

fn validate_mapping(field: &str, mapping: &FomodFileMapping, mod_dir: &Path) -> Result<(), String> {
    let rel_src = validate_rel_path(&format!("{field}.source"), &mapping.source)?;
    if let Some(ref dest) = mapping.destination {
        validate_rel_path(&format!("{field}.destination"), dest)?;
    }
    if rel_src != "." {
        let on_disk = mod_dir.join(&rel_src);
        if !on_disk.exists() {
            return Err(format!(
                "{FOMOD_TOML_FILE_NAME}: {field}.source '{}' does not exist inside '{}'",
                mapping.source,
                mod_dir.display()
            ));
        }
    }
    Ok(())
}

fn validate_spec(spec: &FomodSpec, mod_dir: &Path) -> Result<(), String> {
    if let Some(ref img) = spec.info.image {
        let rel = validate_rel_path("info.image", img)?;
        if !mod_dir.join(&rel).is_file() {
            return Err(format!(
                "{FOMOD_TOML_FILE_NAME}: info.image '{img}' does not exist"
            ));
        }
    }
    for (idx, m) in spec.required_files.iter().enumerate() {
        validate_mapping(&format!("required_files[{idx}]"), m, mod_dir)?;
    }
    for (si, step) in spec.steps.iter().enumerate() {
        if step.name.trim().is_empty() {
            return Err(format!(
                "{FOMOD_TOML_FILE_NAME}: steps[{si}].name must not be empty"
            ));
        }
        if step.groups.is_empty() {
            return Err(format!(
                "{FOMOD_TOML_FILE_NAME}: steps[{si}] ('{}') must declare at least one group",
                step.name
            ));
        }
        for (gi, group) in step.groups.iter().enumerate() {
            if group.name.trim().is_empty() {
                return Err(format!(
                    "{FOMOD_TOML_FILE_NAME}: steps[{si}].groups[{gi}].name must not be empty"
                ));
            }
            if !VALID_GROUP_TYPES.contains(&group.group_type.as_str()) {
                return Err(format!(
                    "{FOMOD_TOML_FILE_NAME}: steps[{si}].groups[{gi}].type '{}' must be one of {}",
                    group.group_type,
                    VALID_GROUP_TYPES.join(", ")
                ));
            }
            if group.options.is_empty() {
                return Err(format!(
                    "{FOMOD_TOML_FILE_NAME}: steps[{si}].groups[{gi}] ('{}') must declare at least one option",
                    group.name
                ));
            }
            for (oi, opt) in group.options.iter().enumerate() {
                if opt.name.trim().is_empty() {
                    return Err(format!(
                        "{FOMOD_TOML_FILE_NAME}: steps[{si}].groups[{gi}].options[{oi}].name must not be empty"
                    ));
                }
                if !VALID_OPTION_TYPES.contains(&opt.option_type.as_str()) {
                    return Err(format!(
                        "{FOMOD_TOML_FILE_NAME}: steps[{si}].groups[{gi}].options[{oi}].type '{}' must be one of {}",
                        opt.option_type,
                        VALID_OPTION_TYPES.join(", ")
                    ));
                }
                if let Some(ref img) = opt.image {
                    let rel = validate_rel_path(
                        &format!("steps[{si}].groups[{gi}].options[{oi}].image"),
                        img,
                    )?;
                    if !mod_dir.join(&rel).is_file() {
                        return Err(format!(
                            "{FOMOD_TOML_FILE_NAME}: option '{}' image '{img}' does not exist",
                            opt.name
                        ));
                    }
                }
                for (fi, f) in opt.files.iter().enumerate() {
                    validate_mapping(
                        &format!("steps[{si}].groups[{gi}].options[{oi}].files[{fi}]"),
                        f,
                        mod_dir,
                    )?;
                }
            }
        }
    }
    for (ci, cond) in spec.conditional_files.iter().enumerate() {
        if cond.when.is_empty() {
            return Err(format!(
                "{FOMOD_TOML_FILE_NAME}: conditional_files[{ci}].when must not be empty"
            ));
        }
        for (fi, f) in cond.files.iter().enumerate() {
            validate_mapping(&format!("conditional_files[{ci}].files[{fi}]"), f, mod_dir)?;
        }
    }
    Ok(())
}

fn render_info_xml(info: &FomodInfoSpec, manifest: &ModManifest) -> String {
    let name = escape_xml(info.name.as_deref().unwrap_or(&manifest.name));
    let author = escape_xml(
        info.author
            .as_deref()
            .or(manifest.author.as_deref())
            .unwrap_or("FableExt Author"),
    );
    let version = escape_xml(info.version.as_deref().unwrap_or(&manifest.version));
    let description = escape_xml(
        info.description
            .as_deref()
            .or(manifest.description.as_deref())
            .unwrap_or("FableExt mod package"),
    );
    let website = info.website.as_deref().or(manifest.homepage.as_deref());

    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <fomod>\n\
         \x20 <Name>{name}</Name>\n\
         \x20 <Author>{author}</Author>\n\
         \x20 <Version>{version}</Version>\n\
         \x20 <Description>{description}</Description>\n"
    );
    if let Some(site) = website {
        xml.push_str(&format!("  <Website>{}</Website>\n", escape_xml(site)));
    }
    xml.push_str("</fomod>\n");
    xml
}

fn render_file_mapping(
    out: &mut String,
    indent: &str,
    mapping: &FomodFileMapping,
    mod_dir: &Path,
    mod_id: &str,
) -> Result<(), String> {
    let rel_src = validate_rel_path("source", &mapping.source)?;
    let is_folder = mapping
        .is_folder
        .unwrap_or_else(|| rel_src == "." || mod_dir.join(&rel_src).is_dir());
    let zip_src = if rel_src == "." {
        mod_id.to_owned()
    } else {
        format!("{mod_id}/{rel_src}")
    };
    let dest = match &mapping.destination {
        Some(d) => validate_rel_path("destination", d)?,
        None => zip_src.clone(),
    };
    let tag = if is_folder { "folder" } else { "file" };
    out.push_str(&format!(
        "{indent}<{tag} source=\"{}\" destination=\"{}\" priority=\"{}\"/>\n",
        escape_xml(&zip_src),
        escape_xml(&dest),
        mapping.priority
    ));
    Ok(())
}

fn render_module_config_xml(
    spec: &FomodSpec,
    mod_dir: &Path,
    manifest: &ModManifest,
) -> Result<String, String> {
    let module_name = escape_xml(spec.info.name.as_deref().unwrap_or(&manifest.name));
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <config xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
         xsi:noNamespaceSchemaLocation=\"http://qconsulting.ca/fo3/ModConfig5.0.xsd\">\n\
         \x20 <moduleName>{module_name}</moduleName>\n"
    );

    if let Some(ref img) = spec.info.image {
        let rel = validate_rel_path("info.image", img)?;
        let zip_img = format!("{}/{}", manifest.mod_id, rel);
        xml.push_str(&format!(
            "  <moduleImage path=\"{}\"/>\n",
            escape_xml(&zip_img)
        ));
    }

    if !spec.required_files.is_empty() {
        xml.push_str("  <requiredInstallFiles>\n");
        for m in &spec.required_files {
            render_file_mapping(&mut xml, "    ", m, mod_dir, &manifest.mod_id)?;
        }
        xml.push_str("  </requiredInstallFiles>\n");
    } else if spec.steps.is_empty() {
        let mod_id = escape_xml(&manifest.mod_id);
        xml.push_str(&format!(
            "  <requiredInstallFiles>\n\
             \x20   <folder source=\"{mod_id}\" destination=\"{mod_id}\" priority=\"0\"/>\n\
             \x20 </requiredInstallFiles>\n"
        ));
    }

    if !spec.steps.is_empty() {
        xml.push_str("  <installSteps order=\"Explicit\">\n");
        for step in &spec.steps {
            xml.push_str(&format!(
                "    <installStep name=\"{}\">\n",
                escape_xml(&step.name)
            ));
            if !step.visible_when.is_empty() {
                xml.push_str("      <visible>\n        <dependencies operator=\"And\">\n");
                for (flag, val) in &step.visible_when {
                    xml.push_str(&format!(
                        "          <flagDependency flag=\"{}\" value=\"{}\"/>\n",
                        escape_xml(flag),
                        escape_xml(val)
                    ));
                }
                xml.push_str("        </dependencies>\n      </visible>\n");
            }
            xml.push_str("      <optionalFileGroups order=\"Explicit\">\n");
            for group in &step.groups {
                xml.push_str(&format!(
                    "        <group name=\"{}\" type=\"{}\">\n",
                    escape_xml(&group.name),
                    escape_xml(&group.group_type)
                ));
                xml.push_str("          <plugins order=\"Explicit\">\n");
                for opt in &group.options {
                    xml.push_str(&format!(
                        "            <plugin name=\"{}\">\n",
                        escape_xml(&opt.name)
                    ));
                    xml.push_str(&format!(
                        "              <description>{}</description>\n",
                        escape_xml(&opt.description)
                    ));
                    if let Some(ref img) = opt.image {
                        let rel = validate_rel_path("option.image", img)?;
                        let zip_img = format!("{}/{}", manifest.mod_id, rel);
                        xml.push_str(&format!(
                            "              <image path=\"{}\"/>\n",
                            escape_xml(&zip_img)
                        ));
                    }
                    if !opt.files.is_empty() {
                        xml.push_str("              <files>\n");
                        for f in &opt.files {
                            render_file_mapping(
                                &mut xml,
                                "                ",
                                f,
                                mod_dir,
                                &manifest.mod_id,
                            )?;
                        }
                        xml.push_str("              </files>\n");
                    }
                    if !opt.flags.is_empty() {
                        xml.push_str("              <conditionFlags>\n");
                        for (k, v) in &opt.flags {
                            xml.push_str(&format!(
                                "                <flag name=\"{}\">{}</flag>\n",
                                escape_xml(k),
                                escape_xml(v)
                            ));
                        }
                        xml.push_str("              </conditionFlags>\n");
                    }
                    xml.push_str(&format!(
                        "              <typeDescriptor>\n                <type name=\"{}\"/>\n              </typeDescriptor>\n",
                        escape_xml(&opt.option_type)
                    ));
                    xml.push_str("            </plugin>\n");
                }
                xml.push_str("          </plugins>\n");
                xml.push_str("        </group>\n");
            }
            xml.push_str("      </optionalFileGroups>\n");
            xml.push_str("    </installStep>\n");
        }
        xml.push_str("  </installSteps>\n");
    }

    if !spec.conditional_files.is_empty() {
        xml.push_str("  <conditionalFileInstalls>\n    <patterns>\n");
        for cond in &spec.conditional_files {
            xml.push_str("      <pattern>\n        <dependencies operator=\"And\">\n");
            for (flag, val) in &cond.when {
                xml.push_str(&format!(
                    "          <flagDependency flag=\"{}\" value=\"{}\"/>\n",
                    escape_xml(flag),
                    escape_xml(val)
                ));
            }
            xml.push_str("        </dependencies>\n        <files>\n");
            for f in &cond.files {
                render_file_mapping(&mut xml, "          ", f, mod_dir, &manifest.mod_id)?;
            }
            xml.push_str("        </files>\n      </pattern>\n");
        }
        xml.push_str("    </patterns>\n  </conditionalFileInstalls>\n");
    }

    xml.push_str("</config>\n");
    Ok(xml)
}

/// Escapes XML special characters for both text nodes and attribute values.
#[must_use]
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> ModManifest {
        ModManifest::from_json_str(
            r#"{
                "schema_version": 1,
                "mod_id": "guild_hud",
                "name": "Guild HUD & Toolkit",
                "version": "1.2.0",
                "author": "Albion <Dev>",
                "description": "HUD \"Deluxe\" Edition",
                "tiers": { "scripts": ["scripts/init.lua"] }
            }"#,
            None,
            None,
        )
        .expect("manifest")
    }

    #[test]
    fn compiles_fomod_toml_with_steps_flags_conditionals_and_escaping() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/init.lua"), "-- init\n").unwrap();
        std::fs::create_dir_all(dir.path().join("patches")).unwrap();
        std::fs::write(dir.path().join("patches/lite.patch.json"), "{}\n").unwrap();

        let toml = r#"
[info]
website = "https://example.invalid/mod?a=1&b=2"

[[required_files]]
source = "scripts"

[[steps]]
name = "Choose Preset & Theme"

[[steps.groups]]
name = "Balance <Mode>"
type = "SelectExactlyOne"

[[steps.groups.options]]
name = "Lite 'Classic'"
description = "Keeps values <= 100 & balanced"
type = "Recommended"
files = [{ source = "patches/lite.patch.json", priority = 5 }]
flags = { preset = "lite" }

[[conditional_files]]
when = { preset = "lite" }
files = [{ source = "scripts/init.lua", destination = "guild_hud/scripts/init.lua" }]
"#;

        let compiled = compile_fomod_toml(toml, dir.path(), &sample_manifest()).expect("compile");
        assert!(compiled
            .info_xml
            .contains("<Name>Guild HUD &amp; Toolkit</Name>"));
        assert!(compiled
            .info_xml
            .contains("<Author>Albion &lt;Dev&gt;</Author>"));
        assert!(compiled
            .info_xml
            .contains("<Website>https://example.invalid/mod?a=1&amp;b=2</Website>"));
        assert!(compiled.module_config_xml.contains("<folder source=\"guild_hud/scripts\" destination=\"guild_hud/scripts\" priority=\"0\"/>"));
        assert!(compiled
            .module_config_xml
            .contains("<installStep name=\"Choose Preset &amp; Theme\">"));
        assert!(compiled
            .module_config_xml
            .contains("<plugin name=\"Lite &apos;Classic&apos;\">"));
        assert!(compiled
            .module_config_xml
            .contains("<description>Keeps values &lt;= 100 &amp; balanced</description>"));
        assert!(compiled.module_config_xml.contains("<file source=\"guild_hud/patches/lite.patch.json\" destination=\"guild_hud/patches/lite.patch.json\" priority=\"5\"/>"));
        assert!(compiled
            .module_config_xml
            .contains("<flag name=\"preset\">lite</flag>"));
        assert!(compiled
            .module_config_xml
            .contains("<conditionalFileInstalls>"));
        assert!(compiled
            .module_config_xml
            .contains("<flagDependency flag=\"preset\" value=\"lite\"/>"));
    }

    #[test]
    fn rejects_path_traversal_and_invalid_group_types() {
        let dir = tempfile::tempdir().unwrap();
        let bad_traversal = r#"
[[required_files]]
source = "../secret.txt"
"#;
        let err = compile_fomod_toml(bad_traversal, dir.path(), &sample_manifest()).unwrap_err();
        assert!(err.contains("escapes"), "{err}");

        let bad_group = r#"
[[steps]]
name = "Page 1"
[[steps.groups]]
name = "Bad"
type = "SelectEverything"
[[steps.groups.options]]
name = "Opt"
"#;
        let err = compile_fomod_toml(bad_group, dir.path(), &sample_manifest()).unwrap_err();
        assert!(err.contains("SelectExactlyOne"), "{err}");
    }
}
