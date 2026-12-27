# Engine packs

`forzatech.json` is FableExt's engine pack for ForzaTech (`sledgehammer.engine-pack/1`). It holds:

- the signals that identify a ForzaTech game from its installed files and the texts in its program,
- a list of every outside source, and the category ("lane") each was filed under,
- the hazards the tools must respect,
- the titles, and a local answer key.

It holds no addresses and no game bytes. The format and the checker are part of [Sledgehammer](https://github.com/fallenclocks/sledgehammer) (`sledgehammer-discover`, see its `packs/README.md`). Each framework keeps the pack for its own game, so ForzaTech's is here.

- **Hazards.** Forza Horizon 6: `refuse_discovery_probes` (no discovery probe in the running game, read-only ones included; reading installed files with the game closed stays allowed) and `require_firewall_block` (gate tests only behind an outbound firewall rule). Fable: `warn`, because nothing public says how the PC build is protected yet. Sledgehammer's self-test harness, its core and the MCP live tools enforce them once a profile or a command names this pack.
- **Refused sources.** The decryption parts of ForzaTools are in the `forbidden` lane. FableExt serves its replacements after the game's own loader has done its work, and decrypts nothing.
- **Lists of names.** `list_names` is `never`.
- **Recipes.** None yet. Fable's first recipes come from day-one discovery, with origin `own`.

CI checks the pack with `sledgehammer-discover pack check` at the Sledgehammer commit the mod builds against (`.github/workflows/engine-pack.yml` reads it from the workspace `Cargo.toml`).
