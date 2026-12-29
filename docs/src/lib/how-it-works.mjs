// The words in the homepage's architecture picture (HowItWorks.astro) and in its Markdown
// version for llms.txt. The README has the same picture as .github/assets/how-it-works.svg.
export const mods = [
  ['Data and assets', 'patches, textures, meshes'],
  ['Lua scripts', 'reload while the game runs'],
  ['Rust and C++ plugins', 'DLLs built on a C ABI'],
];
export const parts = [
  ['Load order and patches', 'merges edits to the same file'],
  ['Lua 5.4 sandbox', 'one per mod, with limits'],
  ['Plugin loader', 'crash reports name the mod'],
  ['Settings menu, console', 'drawn over the game'],
  ['ID table', 'names to game addresses'],
  ['Save data for mods', 'one file per game save'],
];
export const runtime = [
  'Sledgehammer, the shared runtime',
  'loads FableExt, hooks functions, catches crashes, redirects file reads',
];
export const game = 'Fable.exe on Steam';

export function howItWorksMarkdown() {
  const list = (rows) => rows.map(([name, what]) => `- ${name}: ${what}`).join('\n');
  return [
    'From top to bottom, each layer runs on the one below it.',
    `Mods:\n\n${list(mods)}`,
    `FableExt:\n\n${list(parts)}`,
    `${runtime[0]}: ${runtime[1]}.`,
    `${game}.`,
  ].join('\n\n');
}
