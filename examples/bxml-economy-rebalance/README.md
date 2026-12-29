# Economy Rebalance (`bxml-economy-rebalance`)

Changes prices and stock at the Bowerstone blacksmith with a patch and no code. A patch changes only
the values it names, so it works alongside other mods that change the same file. The
[first data mod tutorial](https://fablex.dev/tutorials/first-data-mod/) covers how patches work.

| What changes | Before | After |
| :--- | :--- | :--- |
| Iron sword price | 120 | 150 |
| Guild hammer price | 240 | 270 |
| Hours until the shop restocks | 48 | 24 |
| Whetstone oil | not sold | 5 in stock at 65 gold |

## See what it does

The mock game doesn't apply patches to game files, so use `fablex inspect`. Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml \
  --trace --patches examples/bxml-economy-rebalance --diff
```

It lists every changed value, the mod that changed it, and the values before and after.

## Before you use it in the game

`Economy.bxml` in this folder is a small file we made by hand, and the shop and item names are
stand-ins. Once the game is out, look up the real file and names with `fablex inspect` and update the
patch. Then delete the `assets/` folder, because a file in there replaces the game's own file.

## Settings

Change these in `config.defaults.toml`. [`config.ui.toml`](./config.ui.toml) describes the same
settings for the in-game menu.

| Setting | Default | What it does |
| :--- | :--- | :--- |
| `general.enabled` | `true` | Turns the whole patch on or off. |
| `economy.iron_sword_price_multiplier` | `1.25` | Multiplies the iron sword's price. |
| `economy.guild_hammer_surcharge` | `30` | Gold added to the guild hammer's price. |
| `economy.blacksmith_restock_hours` | `24` | Hours until the blacksmith restocks. |

The patch is [`patches/bowerstone_economy.patch.json`](./patches/bowerstone_economy.patch.json).
