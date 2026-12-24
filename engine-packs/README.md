# Engine packs

`forzatech.json` is fable-ext's engine pack for ForzaTech (`sledgehammer.engine-pack/1`): the signals that recognise a ForzaTech game from its installed files and the texts in its program, the ledger of every outside source and the lane it was filed under, the hazards the tools must obey, the titles and a local answer key. It holds no addresses and no game bytes. The format and the checker live in [Sledgehammer](https://github.com/fallenclocks/sledgehammer) (`sledgehammer-discover`, see its `packs/README.md`); a game's pack lives with the framework that earns the knowledge, so ForzaTech's lives here.

- **Hazards.** Forza Horizon 6: `refuse_discovery_probes` (no discovery probe in the running game, read-only ones included; reading installed files with the game closed stays allowed) and `require_firewall_block` (gate tests only behind an outbound firewall rule). Fable: `warn`, because nothing public says how the PC build is protected yet. Sledgehammer's self-test harness, its core and the MCP live tools enforce them once a profile or a command names this pack.
- **Refused sources.** The decryption parts of ForzaTools are in the `forbidden` lane: fable-ext serves overrides after the game's own loader and decrypts nothing.
- **Lists of names.** `list_names` is `never`.
- **Recipes.** None yet. Fable's first recipes come from day-one discovery, with origin `own`.

CI checks the pack with `sledgehammer-discover pack check` at the Sledgehammer commit the mod builds against (`.github/workflows/engine-pack.yml` reads it from the workspace `Cargo.toml`).
