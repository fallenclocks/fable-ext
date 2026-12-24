//! `fablex explore`: the in-game explorer's view from the command line, over the mock game
//! or a game EXE on disk (types and IDs only; live objects need a running game).

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use fablex_addrlib::{
    resolve, Catalog, CatalogExplorer, IdTable, MockWorld, PeImage, ResolveOptions,
};
use fablex_bridge_api::Explorer;
use fablex_script::explorer_text;
use serde::Serialize;

use crate::cli::{ExploreArgs, ExploreCommand};

fn explorer(args: &ExploreArgs) -> Result<Box<dyn Explorer>, String> {
    if args.mock {
        return Ok(Box::new(fablex_addrlib::mock_explorer(Arc::new(
            MockWorld::new(0, 0),
        ))));
    }
    let Some(exe) = &args.exe else {
        return Err("give --mock, or --exe <game.exe> (with --table <fablex-ids.json>)".to_owned());
    };
    let bytes = std::fs::read(exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?;
    let image = PeImage::from_file_bytes(&bytes).map_err(|e| e.to_string())?;
    let table_path = args.table.clone().or_else(|| {
        let p = exe
            .parent()
            .unwrap_or(Path::new("."))
            .join("fablex-ids.json");
        p.is_file().then_some(p)
    });
    let table = table_path
        .map(|p| IdTable::load(&p).map_err(|e| format!("{}: {e}", p.display())))
        .transpose()?
        .map(|table| super::addrlib::table_for(table, exe));
    let sha = super::addrlib::sha256_hex(&bytes);
    let resolution = table
        .as_ref()
        .map(|t| resolve(t, &sha, &image, &ResolveOptions::default()));
    let label = format!(
        "{} (addresses at the preferred base 0x{:X})",
        exe.file_name().and_then(|n| n.to_str()).unwrap_or("exe"),
        image.image_base()
    );
    let catalog = Catalog::build(
        &label,
        Some(&image),
        image.image_base(),
        table.as_ref(),
        resolution.as_ref(),
        &|_| None,
    );
    Ok(Box::new(CatalogExplorer::new(Arc::new(catalog), None)))
}

fn emit<T: Serialize>(json: bool, value: &T, lines: Vec<String>) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
        );
    } else {
        for l in lines {
            println!("{l}");
        }
    }
    Ok(())
}

/// Executes `fablex explore`.
pub fn execute(args: &ExploreArgs) -> Result<ExitCode, String> {
    let ex = explorer(args)?;
    match &args.command {
        ExploreCommand::Types { filter } => {
            let types = ex.types(filter);
            let mut lines = vec![format!("{} types ({})", types.len(), ex.source_label())];
            lines.extend(explorer_text::type_lines(&types));
            emit(args.json, &types, lines)?;
        }
        ExploreCommand::Type { name } => {
            let Some(d) = ex.type_detail(name) else {
                return Err(format!(
                    "no type named '{name}' (see `fablex explore types`)"
                ));
            };
            let instances = ex.instances(&d.summary.name);
            let lines = explorer_text::type_detail_lines(&d, &instances);
            emit(args.json, &d, lines)?;
        }
        ExploreCommand::Ids { filter } => {
            let ids = ex.ids(filter);
            if ids.is_empty() && !args.json {
                println!("no matching ids");
            } else {
                emit(args.json, &ids, explorer_text::id_lines(&ids))?;
            }
        }
        ExploreCommand::Inspect { target } => {
            let view = ex.inspect(target)?;
            let lines = explorer_text::object_lines(&view);
            emit(args.json, &view, lines)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}
