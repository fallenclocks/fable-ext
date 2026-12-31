# Nexus page for the Cheat Menu

Text for the Cheat Menu's own Nexus Mods page in launch week (issue #41). The mod is in
[`examples/cheat-menu`](../../../examples/cheat-menu/). Don't publish the page before FableExt's own
page is up, because this mod needs it.

| Nexus field | Text |
| :--- | :--- |
| Name | `Cheat Menu` |
| Summary | `God mode, full heal, more health and damage, items, gold and stats in one in-game menu. Everything is off until you turn it on. Needs FableExt.` |
| Category | Cheats, if the Fable page has it |
| Adult content | No |
| Description | [`description.bbcode`](description.bbcode) |
| Requirements | FableExt (its Nexus page) |
| Permissions | MIT license. Others may change it and share it, with the license file. |
| Version | `version` in `manifest.json` |
| Main file | The zip from `fablex pack examples/cheat-menu --out cheat-menu.zip` |

## Before publishing

1. Run the mod in Fable with the final ID table and go through
   [Check these in the real game](../../../examples/cheat-menu/README.md#check-these-in-the-real-game).
2. Look at the log line `Cheat Menu ready: N of 7 cheats work`. In `description.bbcode`, fill in the
   list under "What works right now" and remove the square brackets. If gold and health don't work,
   wait with the page.
3. Take screenshots of the three tabs in the game. There are none yet.
4. Set `nexus_mod_id` in `manifest.json` to the number in the new page's address and pack again, so
   that mod managers can find updates.
