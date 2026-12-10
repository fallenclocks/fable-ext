//! `fablex explain <CODE>`: plain-language help for an `FX-*` code.

use crate::cli::ExplainArgs;
use crate::codes;

/// Executes `fablex explain`.
pub fn execute(args: &ExplainArgs) -> Result<(), String> {
    if args.all {
        if args.markdown {
            print!("{}", codes::catalog_markdown());
        } else if args.json {
            let json = serde_json::to_string_pretty(codes::CATALOG)
                .map_err(|e| format!("failed to serialize codes: {e}"))?;
            println!("{json}");
        } else {
            for h in codes::CATALOG {
                println!("{}  {}", h.code, h.title);
            }
        }
        return Ok(());
    }
    let code = args.code.as_deref().unwrap_or_default();
    let help = codes::lookup(code).ok_or_else(|| {
        format!("unknown code '{code}'. Run `fablex explain --all` to list every code.")
    })?;
    if args.json {
        let json = serde_json::to_string_pretty(help)
            .map_err(|e| format!("failed to serialize code: {e}"))?;
        println!("{json}");
    } else {
        print!("{}", codes::format_text(help));
    }
    Ok(())
}
