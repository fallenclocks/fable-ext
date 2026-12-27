# Run directions

`fable.json` is FableExt's run directions for Fable (`sledgehammer.run-directions/1`). It lists the screens an AI model can tell apart on a screenshot, the input that moves between them, the actions we want named, and what a session must never do. With it, an AI model can run a discovery session in place of a person who plays and narrates. It sends one listed action at a time and looks at a picture of the game after each, and the recording has an exact label and time for every action. The file holds no addresses and no game bytes.

The format, the checker, the planner and the session tools are part of [Sledgehammer](https://github.com/fallenclocks/sledgehammer) (`sledgehammer-discover` and `sledgehammer-mcp`, see its `run-directions/README.md`). Each framework keeps the directions for the game it wants explored, so Fable's are here, next to its engine pack.

- **A wish list for now.** Fable is not out (early access 2027-02-18), so nobody has seen its screens or its key bindings. The file has one state, written from what we expect, and eight actions, none of which sends input yet: `idle` (the control every wish will need) and seven first-hour drafts (buy and sell an item, take and deal damage, gain gold, equip an item, open the inventory). It lists ten wishes: the pause menu opening, closing and running a chosen entry ([pause menu integration](../docs/src/content/docs/architecture/pause-menu-integration.md)), a change of clothing ([character extension points](../docs/src/content/docs/architecture/character-extension-points.md)), and six drafts that go with the first-hour actions: the merchant, damage and gold functions behind the economy and combat value pipelines, and the inventory screen. Plans leave out a wish until its action has steps, so for now a session with this file can look at the game but can't send anything.
- **The EXE name is a guess.** `Fable.exe` is what the profile tries first. The session tools refuse directions for another EXE, so correct `game.exe` once the name is known.
- **The lifecycle functions are not wishes.** `game.world_loaded`, `game.save_game` and `game.load_game` need a save or a load, which a session never does. A developer finds them during recon, as the day-one checklist says.
- **No directions for Forza Horizon 6.** The ForzaTech pack refuses discovery probes in FH6. Sledgehammer refuses to check directions for such a title or to start a session in it, so there is no file for it.

## Day one

1. Set `game.exe` to the EXE's file name.
2. From pictures of the game, say what marks `world`, and add a state for every screen an action ends in (the pause menu first).
3. Write the actions with the keys the game shows, and give each wish its action, its negative (`idle`) and the actions easy to confuse with it. An action that chooses something in a menu needs a way back that a picture can confirm.
4. Raise `version`. CI checks the file and plans a session from it.

A key or a description can be wrong: a trial counts only when the picture after the action shows the screen the directions expect, so the first session shows which ones are.

## Running a session

The developer starts the session, and only the developer can. From fable-ext's self-test bundle, with Sledgehammer's self-test bundle next to it:

```text
.\Run-SledgehammerHarness-Fable.cmd -Scenario record -AiSession -RecordMinutes 60
```

When the window says so, load a save, stand somewhere quiet and leave the game in front. The AI model works through `sledgehammer-mcp`, started with the game's EXE and these two files added to its command (the whole command is in the Sledgehammer bundle's README, under "Run the whole discovery pipeline on a game"):

```text
--directions "<fable-ext>\run-directions\fable.json" --pack "<fable-ext>\engine-packs\forzatech.json"
```

`<fable-ext>` is a checkout of this repository.

The model then has the seven `session_*` tools and can only send the listed actions. Press Pause in the game to hold its input, and switch to another window to make it wait. Pictures, the trace and the session's journal stay on that PC.

CI checks every file here with `sledgehammer-discover directions check` and plans it with `directions plan` at the Sledgehammer commit the mod builds against (`.github/workflows/run-directions.yml` reads it from the workspace `Cargo.toml`), so the checker and the crates always move together. This shows that the file is consistent. Whether a key does what the file says can only be seen in the game.
