//! Run against the local, synthetic Sledgehammer patch_review drill only.
use fablex_addrlib::{resolve, resolver::scan_id, IdTable, PeImage, ResolveOptions, Rva};
use fablex_cli::commands::addrlib::sha256_hex;
use std::{fs, path::PathBuf, process::Command};

fn run(command: &mut Command, success: bool) -> Vec<u8> {
    let result = command.output().unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    if !success {
        assert!(result.stdout.is_empty());
    }
    result.stdout
}

#[test]
#[ignore = "requires SLEDGEHAMMER_PATCH_FIXTURES with synthetic A/B/C outputs"]
fn reviewed_package_drill() {
    let root = PathBuf::from(std::env::var_os("SLEDGEHAMMER_PATCH_FIXTURES").unwrap())
        .canonicalize()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let baseline = temp.path().join("baseline.json");
    let reviewed = temp.path().join("reviewed.json");
    fs::write(&baseline, IdTable::new("fable").to_json().unwrap()).unwrap();
    let tool = env!("CARGO_BIN_EXE_fablex");
    for (name, previous) in [("A", None), ("B", Some("A")), ("C", Some("B"))] {
        let dir = root.join(name);
        let exe = dir.join("sample.exe");
        let package = temp.path().join(name);
        fs::create_dir(&package).unwrap();
        for file in ["manifest.json", "table.shrt"] {
            fs::copy(dir.join("package").join(file), package.join(file)).unwrap();
        }
        let manifest = fs::read(package.join("manifest.json")).unwrap();
        let pin = sha256_hex(&manifest);
        let standalone = |module: &std::path::Path| {
            let mut cmd = Command::new(tool);
            cmd.args(["addrlib", "preview-review", "--table"])
                .arg(&baseline)
                .arg("--exe")
                .arg(module)
                .arg("--bundle")
                .arg(dir.join("bundle.json"))
                .arg("--selection")
                .arg(dir.join("selection.json"))
                .arg("--review")
                .arg(dir.join("review.json"));
            cmd
        };
        if name == "B" {
            let stale = standalone(&root.join("A/sample.exe")).output().unwrap();
            assert!(!stale.status.success());
            assert!(stale.stdout.is_empty());
            assert!(String::from_utf8_lossy(&stale.stderr).contains("input digest"));
        }
        let review = run(&mut standalone(&exe), true);
        fs::write(&reviewed, &review).unwrap();
        let approved = IdTable::load(&reviewed).unwrap();
        let bundle = package.join("bundle.json");
        fs::copy(dir.join("bundle.json"), &bundle).unwrap();
        let decisions = package.join("review.json");
        fs::copy(dir.join("review.json"), &decisions).unwrap();
        let invoke = |summary: bool,
                      library: &str,
                      module: &std::path::Path,
                      digest: &str,
                      parent: Option<&str>,
                      ok: bool| {
            let mut cmd = Command::new(tool);
            cmd.args(["addrlib", "preview-package", "--table"])
                .arg(&baseline)
                .arg("--bundle")
                .arg(&bundle)
                .arg("--selection")
                .arg(dir.join("selection.json"))
                .arg("--review")
                .arg(&decisions)
                .arg("--exe")
                .arg(module)
                .arg("--package")
                .arg(&package)
                .args(["--library", library, "--manifest-sha256", digest]);
            if let Some(p) = parent {
                cmd.arg("--parent-manifest")
                    .arg(root.join(p).join("package/manifest.json"));
            }
            if summary {
                cmd.arg("--summary");
            }
            run(&mut cmd, ok)
        };
        let preview =
            |library: &str,
             module: &std::path::Path,
             digest: &str,
             parent: Option<&str>,
             ok: bool| invoke(false, library, module, digest, parent, ok);
        invoke(true, "demo.health", &exe, &"0".repeat(64), previous, false);
        let payload = package.join("table.shrt");
        let original = fs::read(&payload).unwrap();
        fs::write(&payload, &original[1..]).unwrap();
        preview("demo.health", &exe, &pin, previous, false);
        fs::write(&payload, original).unwrap();
        preview("another.game", &exe, &pin, previous, false);
        preview("demo.health", &exe, &"0".repeat(64), previous, false);
        preview(
            "demo.health",
            &root
                .join(if name == "A" { "B" } else { "A" })
                .join("sample.exe"),
            &pin,
            previous,
            false,
        );
        if previous.is_some() {
            preview("demo.health", &exe, &pin, None, false);
        }
        if name == "C" {
            preview("demo.health", &exe, &pin, Some("A"), false);
        }
        let bytes = fs::read(&exe).unwrap();
        let hash = sha256_hex(&bytes);
        fs::remove_file(&decisions).unwrap();
        preview("demo.health", &exe, &pin, previous, false);
        fs::copy(
            root.join(if name == "A" { "B" } else { "A" })
                .join("review.json"),
            &decisions,
        )
        .unwrap();
        preview("demo.health", &exe, &pin, previous, false);
        fs::copy(dir.join("review.json"), &decisions).unwrap();
        if name == "A" {
            // Repin altered manifests to isolate the independent contract checks.
            use serde_json::{json, Value};
            for (key, field, change) in [
                ("health.get", "contract_revision", json!(2)),
                ("health.get", "contract_sha256", json!("0".repeat(64))),
                (
                    "health.value",
                    "contract_sha256",
                    json!(sha256_hex(br#"["field_offset","Health","f32",null]"#)),
                ),
                ("health.get", "key", json!("other.game")),
            ] {
                let mut altered: Value = serde_json::from_slice(&manifest).unwrap();
                let symbol = altered["symbols"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|s| s["key"] == key)
                    .unwrap();
                symbol[field] = change;
                let bytes = serde_json::to_vec(&altered).unwrap();
                fs::write(package.join("manifest.json"), &bytes).unwrap();
                preview("demo.health", &exe, &sha256_hex(&bytes), previous, false);
            }
            fs::write(package.join("manifest.json"), &manifest).unwrap();
        }
        if name == "B" || name == "C" {
            use serde_json::{json, Value};
            let mut b: Value = serde_json::from_slice(&fs::read(&bundle).unwrap()).unwrap();
            let mut r: Value = serde_json::from_slice(&fs::read(&decisions).unwrap()).unwrap();
            for list in [&mut b["approved"], &mut r["decisions"]] {
                list.as_array_mut()
                    .unwrap()
                    .retain(|d| d["id"] != "health.set");
            }
            b["candidates"]
                .as_array_mut()
                .unwrap()
                .retain(|c| c["id"] != "health.set");
            b["diff"]["health.set"] = json!("withheld");
            b["rejected"] = json!([{"id":"health.set","reason":"no review decision"}]);
            let r = serde_json::to_vec(&r).unwrap();
            b["review_sha256"] = json!(sha256_hex(&r));
            fs::write(&decisions, r).unwrap();
            fs::write(&bundle, serde_json::to_vec(&b).unwrap()).unwrap();
            run(
                Command::new(tool)
                    .args(["addrlib", "preview-review", "--table"])
                    .arg(&baseline)
                    .arg("--exe")
                    .arg(&exe)
                    .arg("--bundle")
                    .arg(&bundle)
                    .arg("--selection")
                    .arg(dir.join("selection.json"))
                    .arg("--review")
                    .arg(&decisions),
                false,
            );
            let withheld = preview("demo.health", &exe, &pin, previous, name == "C");
            if name == "C" {
                let t = IdTable::from_json(std::str::from_utf8(&withheld).unwrap()).unwrap();
                assert_eq!(
                    t.ids["health.set"],
                    IdTable::load(&baseline).unwrap().ids["health.set"]
                );
                assert_eq!(t.table_version, approved.table_version + 1);
                assert!(t.builds[&hash].held.contains("health.set"));
                assert_eq!(t.builds[&hash].offsets.len(), 2);
                let image = PeImage::from_file_bytes(&bytes).unwrap();
                assert!(resolve(&t, &hash, &image, &ResolveOptions::default())
                    .failed
                    .contains_key("health.set"));
            }
            fs::copy(dir.join("bundle.json"), &bundle).unwrap();
            fs::copy(dir.join("review.json"), &decisions).unwrap();
            if name == "C" {
                assert_eq!(withheld, preview("demo.health", &exe, &pin, previous, true));
            }
        }
        if name == "C" {
            for (field, value) in [
                ("contract_revision", serde_json::json!(2)),
                ("contract_sha256", serde_json::json!("a".repeat(64))),
                ("record_sha256", serde_json::json!("b".repeat(64))),
            ] {
                let mut forged: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
                let setter = forged["symbols"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|s| s["key"] == "health.set")
                    .unwrap();
                setter[field] = value;
                let bytes = serde_json::to_vec(&forged).unwrap();
                fs::write(package.join("manifest.json"), &bytes).unwrap();
                invoke(
                    true,
                    "demo.health",
                    &exe,
                    &sha256_hex(&bytes),
                    previous,
                    false,
                );
            }
            fs::write(package.join("manifest.json"), &manifest).unwrap();
        }
        let output = preview("demo.health", &exe, &pin, previous, true);
        let summary = invoke(true, "demo.health", &exe, &pin, previous, true);
        let index = package.join("index.json");
        let check_set = |short: bool, mixed: bool, ok: bool| {
            let mut cmd = Command::new(tool);
            cmd.args(["addrlib", "preview-package", "--table"])
                .arg(&baseline)
                .arg("--exe")
                .arg(&exe)
                .arg("--package")
                .arg(&package)
                .args([
                    "--library",
                    "demo.health",
                    "--manifest-sha256",
                    &pin,
                    "--review-set",
                ])
                .arg(&index);
            if let Some(p) = previous {
                cmd.arg("--parent-manifest")
                    .arg(root.join(p).join("package/manifest.json"));
            }
            if short {
                cmd.arg("--summary");
            }
            if mixed {
                cmd.arg("--review").arg(&decisions);
            }
            run(&mut cmd, ok)
        };
        let mut set = split_review(&dir, &package, false);
        for _ in 0..2 {
            fs::write(&index, serde_json::to_vec(&set).unwrap()).unwrap();
            assert_eq!(check_set(false, false, true), output);
            assert_eq!(check_set(true, false, true), summary);
            set["batches"].as_array_mut().unwrap().reverse();
        }
        check_set(false, true, false);
        fs::write(package.join("fields.json"), b"{}").unwrap();
        check_set(false, false, false);
        let duplicate = split_review(&dir, &package, true);
        fs::write(&index, serde_json::to_vec(&duplicate).unwrap()).unwrap();
        check_set(false, false, false);
        let report: serde_json::Value = serde_json::from_slice(&summary).unwrap();
        let release = match name {
            "A" => 1,
            "B" => 2,
            _ => 3,
        };
        assert_eq!(
            report,
            serde_json::json!({
                "schema":"sledgehammer.framework-preview/1","framework":"fable-ext","library":"demo.health",
                "build":hash,"release":release,"manifest_sha256":pin,"candidate_sha256":sha256_hex(&output),
                "table_revision":if name=="C" {5} else {release+1},"min_reader":if name=="C" {2} else {1},
                "entries":[
                    {"key":"health.get","kind":"function","status":"available"},
                    {"key":"health.set","kind":"function","status":if name=="C" {"held"} else {"available"}},
                    {"key":"health.value","kind":"field_offset","status":"available"}
                ]
            })
        );
        save_report(name, &summary);
        if name == "C" {
            let wire: serde_json::Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(wire["min_reader"], 2);
        }
        let prior = IdTable::load(&baseline).unwrap();
        if name == "C" {
            partial_parent(&root, &prior, false);
        }
        fs::write(&baseline, output).unwrap();
        let candidate = IdTable::load(&baseline).unwrap();
        let mut expected = approved.clone();
        if name == "C" {
            expected
                .ids
                .insert("health.set".into(), prior.ids["health.set"].clone());
        }
        assert_eq!(candidate.ids, expected.ids);
        assert_eq!(candidate.anchors().anchors, expected.anchors().anchors);
        assert!(!candidate.ids.contains_key("alpha.pending"));
        for (key, build) in &approved.builds {
            if key != &hash {
                assert_eq!(&candidate.builds[key], build);
            }
        }
        if name == "C" {
            let image = PeImage::from_file_bytes(&bytes).unwrap();
            assert!(scan_id(&image, &candidate, "health.set").is_ok());
            let result = resolve(&candidate, &hash, &image, &ResolveOptions::default());
            assert_eq!(result.failed.len(), 1);
            assert!(result.failed.contains_key("health.set"));
            assert!(!candidate.builds[&hash].offsets.contains_key("health.set"));
            assert!(candidate.builds[&hash].held.contains("health.set"));
            assert_eq!(result.resolved["health.value"].rva, Rva(0x28));
            assert_eq!(candidate.table_version, approved.table_version + 1);
        } else {
            assert_eq!(candidate, approved);
        }
    }
    if root.join("D").is_dir() {
        partial_parent(&root, &IdTable::load(&baseline).unwrap(), true);
        reopen(&root, &baseline);
    }
}

fn save_report(name: &str, summary: &[u8]) {
    if let Some(out) = std::env::var_os("SLEDGEHAMMER_FRAMEWORK_REPORTS") {
        use std::io::Write;
        let out = PathBuf::from(out);
        assert!(out.is_dir());
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out.join(format!("{name}.json")))
            .unwrap()
            .write_all(summary)
            .unwrap();
    }
}

fn reopen(root: &std::path::Path, baseline: &std::path::Path) {
    let c = root.join("C");
    let d = root.join("D");
    let exe = c.join("sample.exe");
    let hash = sha256_hex(&fs::read(&exe).unwrap());
    let original = fs::read(baseline).unwrap();
    let mut old = IdTable::load(baseline).unwrap();
    let build = old.builds.get_mut(&hash).unwrap();
    build.exe_version = "synthetic".into();
    build.steam_build_id = Some(42);
    fs::write(baseline, old.to_json().unwrap()).unwrap();
    let pin = sha256_hex(&fs::read(d.join("package/manifest.json")).unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let bundle_path = scratch.path().join("bundle.json");
    fs::copy(d.join("bundle.json"), &bundle_path).unwrap();
    let command = |parent: Option<&str>, review: &str, standalone: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fablex"));
        cmd.args([
            "addrlib",
            if standalone {
                "preview-review"
            } else {
                "preview-package"
            },
            "--table",
        ])
        .arg(baseline)
        .arg("--exe")
        .arg(&exe)
        .arg("--selection")
        .arg(c.join("selection.json"))
        .arg("--bundle")
        .arg(&bundle_path)
        .arg("--review")
        .arg(if review == "modified" {
            scratch.path().join("review.json")
        } else {
            root.join(review).join("review.json")
        });
        if !standalone {
            cmd.arg("--package").arg(d.join("package")).args([
                "--library",
                "demo.health",
                "--manifest-sha256",
                &pin,
            ]);
            if let Some(p) = parent {
                cmd.arg("--parent-manifest")
                    .arg(root.join(p).join("package/manifest.json"));
            }
        }
        cmd
    };
    let invoke = |parent: Option<&str>, review: &str, standalone: bool, ok: bool| {
        run(&mut command(parent, review, standalone), ok)
    };
    invoke(None, "D", true, false);
    invoke(None, "D", false, false);
    invoke(Some("B"), "D", false, false);
    invoke(Some("C"), "C", false, false);
    // Replay a fully consistent C approval pair under the D package.
    fs::copy(c.join("bundle.json"), &bundle_path).unwrap();
    invoke(Some("C"), "C", false, false);
    let parent_pin = sha256_hex(&fs::read(c.join("package/manifest.json")).unwrap());
    for (key, ack, null_in) in [
        ("health.set", None, None),
        ("health.set", Some("0".repeat(64)), None),
        ("health.set", Some(parent_pin.to_ascii_uppercase()), None),
        ("health.get", Some(parent_pin), None),
        ("health.get", None, Some("review")),
        ("health.get", None, Some("bundle")),
    ] {
        use serde_json::Value;
        let load = |name: &str| -> Value {
            serde_json::from_slice(&fs::read(d.join(name)).unwrap()).unwrap()
        };
        let mut review = load("review.json");
        let mut bundle = load("bundle.json");
        for (source, list) in [
            ("review", &mut review["decisions"]),
            ("bundle", &mut bundle["approved"]),
        ] {
            let decision = list
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|r| r["id"] == key)
                .unwrap();
            if null_in == Some(source) {
                decision["reopens_parent_sha256"] = Value::Null;
            } else if let Some(value) = &ack {
                decision["reopens_parent_sha256"] = Value::String(value.clone());
            } else {
                decision
                    .as_object_mut()
                    .unwrap()
                    .remove("reopens_parent_sha256");
            }
        }
        let bytes = serde_json::to_vec(&review).unwrap();
        bundle["review_sha256"] = Value::String(sha256_hex(&bytes));
        fs::write(scratch.path().join("review.json"), bytes).unwrap();
        fs::write(&bundle_path, serde_json::to_vec(&bundle).unwrap()).unwrap();
        invoke(Some("C"), "modified", false, false);
    }
    fs::copy(d.join("bundle.json"), &bundle_path).unwrap();
    let output = invoke(Some("C"), "D", false, true);
    let restored = IdTable::from_json(std::str::from_utf8(&output).unwrap()).unwrap();
    assert_eq!(restored.table_version, old.table_version + 1);
    assert_eq!(restored.builds.len(), old.builds.len());
    for (key, b) in &old.builds {
        if key != &hash {
            assert_eq!(&restored.builds[key], b);
        }
    }
    let build = &restored.builds[&hash];
    assert_eq!(build.steam_build_id, Some(42));
    assert_eq!(build.exe_version, "synthetic");
    assert!(build.held.is_empty());
    assert!(build.offsets.contains_key("health.set"));
    fs::write(baseline, output).unwrap();
    invoke(Some("C"), "D", false, false);
    old.builds.get_mut(&hash).unwrap().held.clear();
    fs::write(baseline, old.to_json().unwrap()).unwrap();
    invoke(Some("C"), "D", false, false);

    // Report the real C -> D transition without the metadata test overrides.
    fs::write(baseline, original).unwrap();
    assert!(IdTable::load(baseline).unwrap().builds[&hash]
        .held
        .contains("health.set"));
    let candidate = invoke(Some("C"), "D", false, true);
    let summary = run(command(Some("C"), "D", false).arg("--summary"), true);
    let report: serde_json::Value = serde_json::from_slice(&summary).unwrap();
    assert_eq!(
        report,
        serde_json::json!({
            "schema":"sledgehammer.framework-preview/1","framework":"fable-ext","library":"demo.health",
            "build":hash,"release":4,"manifest_sha256":pin,"candidate_sha256":sha256_hex(&candidate),
            "table_revision":restored.table_version,"min_reader":1,
            "entries":[
                {"key":"health.get","kind":"function","status":"available"},
                {"key":"health.set","kind":"function","status":"available"},
                {"key":"health.value","kind":"field_offset","status":"available"}
            ]
        })
    );
    save_report("D", &summary);
}

// Split a complete synthetic review into two independently digest-bound exports.
// Both carry the same prior records, including unselected IDs in each diff.
fn split_review(
    dir: &std::path::Path,
    out: &std::path::Path,
    duplicate: bool,
) -> serde_json::Value {
    use serde_json::{json, Value};
    let load = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(dir.join(file)).unwrap()).unwrap()
    };
    let mut batches = Vec::new();
    for group in ["fields", "functions"] {
        let mut selection = load("selection.json");
        let mut review = load("review.json");
        let mut bundle = load("bundle.json");
        let include = |key: &str| {
            (key == "health.value") == (group == "fields") || (duplicate && key == "health.get")
        };
        let filter = |rows: &mut Value| {
            rows.as_array_mut()
                .unwrap()
                .retain(|row| include(row["id"].as_str().unwrap()))
        };
        filter(&mut selection["entries"]);
        filter(&mut review["decisions"]);
        filter(&mut bundle["approved"]);
        filter(&mut bundle["candidates"]);
        bundle["attempted"] = json!(selection["entries"].as_array().unwrap().len());
        bundle["diff"]
            .as_object_mut()
            .unwrap()
            .retain(|key, change| {
                if include(key) {
                    return true;
                }
                *change = json!("unselected");
                selection["previous"]
                    .as_array()
                    .is_some_and(|prior| prior.iter().any(|p| p["id"] == *key))
            });
        let s = serde_json::to_vec(&selection).unwrap();
        review["selection_sha256"] = json!(sha256_hex(&s));
        bundle["selection_sha256"] = review["selection_sha256"].clone();
        let r = serde_json::to_vec(&review).unwrap();
        bundle["review_sha256"] = json!(sha256_hex(&r));
        let filename = format!("{group}.json");
        let decisions = format!("{group}.review.json");
        fs::write(out.join(&filename), &s).unwrap();
        fs::write(out.join(&decisions), &r).unwrap();
        fs::write(
            out.join(format!("{filename}.bundle.json")),
            serde_json::to_vec(&bundle).unwrap(),
        )
        .unwrap();
        batches.push(json!({"selection":filename,"selection_sha256":sha256_hex(&s),"review":decisions,"review_sha256":sha256_hex(&r)}));
    }
    json!({"schema":"sledgehammer.review-set/1","batches":batches})
}

// C alone can reopen on D. A variant of B with no field and an already
// held setter can advance to C while only reviewing the getter and new field.
fn partial_parent(root: &std::path::Path, prior: &IdTable, same_build: bool) {
    use serde_json::{json, Value};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let parent = root.join(if same_build { "C" } else { "B" });
    let next = root.join(if same_build { "D" } else { "C" });
    let load =
        |file: PathBuf| -> Value { serde_json::from_slice(&fs::read(file).unwrap()).unwrap() };
    let manifest = load(next.join("package/manifest.json"));
    let mut previous = load(parent.join("package/manifest.json"));
    let hash = previous["build"].as_str().unwrap().to_owned();
    let mut table = prior.clone();
    table.builds.retain(|key, _| key == &hash);
    let build = table.builds.get_mut(&hash).unwrap();
    build.exe_version = "kept".into();
    table.ids.get_mut("health.set").unwrap().description = "original".into();
    let mut selection = load(root.join("C/selection.json"));
    let mut review = load(next.join("review.json"));
    let mut bundle = load(next.join("bundle.json"));
    let previous_rows = selection["previous"].as_array_mut().unwrap();
    previous_rows.retain(|p| p["id"] != "health.set" && (same_build || p["id"] != "health.value"));
    if same_build {
        for p in previous_rows {
            p["expected"] = json!(build.offsets[p["id"].as_str().unwrap()].0);
        }
        bundle["diff"]["health.set"] = json!("added");
        bundle["diff"]["health.value"] = json!("same_location");
    } else {
        table.ids.remove("health.value");
        build.offsets.remove("health.value");
        build.offsets.remove("health.set");
        build.held.insert("health.set".into());
        let symbols = previous["symbols"].as_array_mut().unwrap();
        symbols.retain(|s| s["key"] != "health.value");
        symbols
            .iter_mut()
            .find(|s| s["key"] == "health.set")
            .unwrap()["status"] = json!("held");
        for list in [
            &mut selection["entries"],
            &mut review["decisions"],
            &mut bundle["candidates"],
        ] {
            list.as_array_mut()
                .unwrap()
                .retain(|r| r["id"] != "health.set");
        }
        bundle["approved"] = review["decisions"].clone();
        bundle["attempted"] = json!(2);
        bundle["diff"].as_object_mut().unwrap().remove("health.set");
        bundle["diff"]["health.value"] = json!("added");
    }
    fs::copy(next.join("package/table.shrt"), dir.join("table.shrt")).unwrap();
    let project = |t: &IdTable, s: &Value, reservation: Option<(bool, bool)>, ok: bool| {
        let mut previous = previous.clone();
        let mut manifest = manifest.clone();
        let mut r = review.clone();
        let mut b = bundle.clone();
        if let Some((bound, _)) = reservation {
            let mut field = manifest["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["key"] == "health.value")
                .unwrap()
                .clone();
            field["status"] = json!("held");
            if !bound {
                field["contract_sha256"] = Value::Null;
            }
            previous["symbols"].as_array_mut().unwrap().insert(1, field);
        }
        let previous_bytes = if same_build {
            fs::read(parent.join("package/manifest.json")).unwrap()
        } else {
            serde_json::to_vec(&previous).unwrap()
        };
        manifest["parent_sha256"] = json!(sha256_hex(&previous_bytes));
        if let Some((_, true)) = reservation {
            r["decisions"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|d| d["id"] == "health.value")
                .unwrap()["reopens_parent_sha256"] = manifest["parent_sha256"].clone();
            b["approved"] = r["decisions"].clone();
        }
        let bytes = serde_json::to_vec(&manifest).unwrap();
        fs::write(dir.join("manifest.json"), &bytes).unwrap();
        fs::write(dir.join("parent.json"), previous_bytes).unwrap();
        let selection = serde_json::to_vec(s).unwrap();
        r["selection_sha256"] = json!(sha256_hex(&selection));
        b["selection_sha256"] = r["selection_sha256"].clone();
        let decisions = serde_json::to_vec(&r).unwrap();
        b["review_sha256"] = json!(sha256_hex(&decisions));
        fs::write(dir.join("table.json"), t.to_json().unwrap()).unwrap();
        fs::write(dir.join("selection.json"), selection).unwrap();
        fs::write(dir.join("review.json"), decisions).unwrap();
        fs::write(dir.join("bundle.json"), serde_json::to_vec(&b).unwrap()).unwrap();
        run(
            Command::new(env!("CARGO_BIN_EXE_fablex"))
                .current_dir(dir)
                .args([
                    "addrlib",
                    "preview-package",
                    "--table",
                    "table.json",
                    "--selection",
                    "selection.json",
                    "--review",
                    "review.json",
                    "--bundle",
                    "bundle.json",
                    "--package",
                    ".",
                    "--parent-manifest",
                    "parent.json",
                    "--library",
                    "demo.health",
                    "--manifest-sha256",
                    &sha256_hex(&bytes),
                    "--exe",
                ])
                .arg(root.join("C/sample.exe")),
            ok,
        )
    };
    let invoke = |t: &IdTable, s: &Value, ok: bool| project(t, s, None, ok);
    let bytes = invoke(&table, &selection, true);
    if !same_build {
        // A first binding of an unbound reservation must project exactly as
        // a new declaration, with the same historical fallback protection.
        assert_eq!(
            project(&table, &selection, Some((false, true)), true),
            bytes
        );
        project(&table, &selection, Some((false, false)), false);
        project(&table, &selection, Some((true, true)), false);
    }
    let projected = IdTable::from_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(
        projected.table_version,
        table.table_version + if same_build { 1 } else { 2 }
    );
    assert!(!projected.ids.contains_key("alpha.pending"));
    let current = &projected.builds[manifest["build"].as_str().unwrap()];
    assert_eq!(current.held.contains("health.set"), !same_build);
    assert_eq!(current.offsets.contains_key("health.set"), same_build);
    assert_eq!(current.offsets["health.value"], Rva(0x28));
    assert_eq!(projected.ids["health.set"].description, "original");
    assert_eq!(projected.builds[&hash].exe_version, "kept");
    if !same_build {
        let old_bytes = fs::read(parent.join("sample.exe")).unwrap();
        let image = PeImage::from_file_bytes(&old_bytes).unwrap();
        assert!(scan_id(&image, &projected, "health.value").is_ok());
        let result = resolve(&projected, &hash, &image, &ResolveOptions::default());
        assert!(result.failed.contains_key("health.value"));
        let historical = &projected.builds[&hash];
        assert!(historical.held.contains("health.value"));
        assert!(historical.held.contains("health.set"));
        assert_eq!(historical.offsets, table.builds[&hash].offsets);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["min_reader"],
            2
        );
    }
    let mut stale = table.clone();
    let b = stale.builds.get_mut(&hash).unwrap();
    b.held.clear();
    b.offsets.insert("health.set".into(), Rva(0x1080));
    invoke(&stale, &selection, false);
    let mut wrong = selection.clone();
    wrong["previous"][0]["expected"] = json!(0x1041);
    invoke(&table, &wrong, false);
    if same_build {
        table
            .ids
            .get_mut("health.value")
            .unwrap()
            .field
            .as_mut()
            .unwrap()
            .owner = "Wrong".into();
        invoke(&table, &selection, false);
    }
}
