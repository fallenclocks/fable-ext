// The words in the homepage's start-up animation (StartUp.astro) and in its Markdown version
// for llms.txt. The order is the one in reference/runtime-config.md.
export const steps = [
  ['You start Fable', 'FableExt sits in the game folder, so it loads while the game is still starting.'],
  ['It checks the game and your mods', 'FableExt identifies your version of the game and puts your mods in order. A mod with a problem is turned off, and the others still load.'],
  ['It finds the parts mods need', 'Mods ask for parts of the game by name. FableExt uses the ID table to find where each one is in your version.'],
  ['Data mods go in', 'Changed prices, textures and models are ready before the game reads its files. The original files stay as they are.'],
  ['The game draws its first frame', 'Now the mods with code start. Plugins go first, then Lua scripts.'],
];

export function startUpMarkdown() {
  return steps.map(([name, what], i) => `${i + 1}. ${name}. ${what}`).join('\n');
}
