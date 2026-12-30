// The words of the animations in src/components/explainers/, by component name. They are also
// the Markdown version of each animation for llms.txt and the .md pages.
export const explainers = {
  // The order is the one in reference/runtime-config.md.
  StartUp: [
    ['You start Fable', 'FableExt sits in the game folder, so it loads while the game is still starting.'],
    ['It checks the game and your mods', 'FableExt identifies your version of the game and puts your mods in order. A mod with a problem is turned off, and the others still load.'],
    ['It finds the parts mods need', 'Mods ask for parts of the game by name. FableExt uses the ID table to find where each one is in your version.'],
    ['Data mods go in', 'Changed prices, textures and models are ready before the game reads its files. The original files stay as they are.'],
    ['The game draws its first frame', 'Now the mods with code start. Plugins go first, then Lua scripts.'],
  ],
  // See getting-started/game-updates and reference/address-library.
  PatchDay: [
    ['Everything works', 'Each name in the ID table points to the right place in the game.'],
    ['Fable gets an update', 'The code inside the game moves. The old places in the table are now wrong.'],
    ['FableExt searches again', 'The next time you play, it looks through the new version for each part and checks what it finds before using it.'],
    ['It turns off what it can\'t support', 'If a part can\'t be found, the mods that need it are switched off. All your other mods still load.'],
    ['A new ID table brings them back', 'It\'s a small download. Once it\'s installed, the mods that were switched off load again. You don\'t have to reinstall them.'],
  ],
  // See cookbook/tier1-patches-and-assets.
  TwoPatches: [
    ['Two mods patch the same file', 'Each patch lists only the values it changes, so neither mod brings its own copy of the whole file.'],
    ['They change different values', 'Mod A changes the sword and Mod B changes the hammer. Both changes stay.'],
    ['They multiply the same value', 'Mod B raises the sword\'s price too. The multipliers combine: 120 × 1.25 × 1.10 = 165.'],
    ['They set the same value', 'Only one number can win here, so the mod that loads last decides. fablex check tells you about it.'],
    ['The game reads the result', 'FableExt gives the game a finished copy with every change in it. The original file stays as it is.'],
  ],
  // See architecture/fault-isolation-and-seh and the [supervisor] defaults.
  BrokenMod: [
    ['A Lua mod makes an error', 'FableExt stops that one call and counts a strike against the mod. The game and your other mods keep running.'],
    ['Three strikes pause it', 'If a mod gets three strikes in about ten seconds, it\'s paused for a while and then gets another try.'],
    ['It\'s turned off if it keeps failing', 'After two pauses, three more strikes turn the mod off. What it stored in your save is kept.'],
    ['A plugin crash closes the game', 'Plugins run as part of the game, so FableExt can\'t contain a crash in one. The game closes right away, before the damage can spread to a save.'],
    ['The report names the mod', 'FableExt writes a crash report to your PC that says which mod was running. Nothing is uploaded.'],
  ],
  // See reference/runtime-config, "co-saves".
  SaveData: [
    ['A mod keeps track of something', 'This one counts the bounties you finish. So far you have done 3.'],
    ['You save the game', 'FableExt writes a second file for the mods, called a co-save. It goes in FableExt\'s own folder, not in the game\'s save folder.'],
    ['You play on and save again', 'You finish more bounties and save to a new slot. That save gets its own co-save.'],
    ['You load the older save', 'FableExt loads the co-save that belongs to it, so the mod is back at 3 as well.'],
    ['You rename a save', 'FableExt recognizes a save by what is in it, not by its name. The mod data still belongs to it.'],
  ],
};

export function explainerMarkdown(name) {
  return explainers[name].map(([title, what], i) => `${i + 1}. ${title}. ${what}`).join('\n');
}
