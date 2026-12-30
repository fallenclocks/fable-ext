// The words of the homepage's arch story, for the page and for its Markdown copy.
export const archStory = [
  { title: 'You start Fable', text: "FableExt is the keystone. It sits in the game folder, so it's there while the game is still starting, before any mod." },
  { title: 'It checks your mods', text: 'FableExt identifies your version of the game and puts your mods in order. A mod with a problem stays behind, and the others still load.' },
  { title: 'It finds where they fit', text: 'Mods ask for parts of the game by name. FableExt looks up where each one is in your version.' },
  { title: 'Data mods go in', text: 'Changed prices, textures and models are ready before the game reads its files. The original files stay as they are.' },
  { title: 'The first frame', text: 'The game draws its world, and the mods with code start. Plugins go first, then Lua scripts.' },
  { title: 'Then the game updates', text: 'The code inside the game moves, and nothing is where the mods expect it.' },
  { title: 'FableExt puts it back', text: "It searches the new version, finds the parts again and checks them. If one can't be found, only the mods that need it are switched off, until a new ID table brings them back." },
  { title: 'Install it once', text: 'Mods sit on FableExt, so most game updates need a new table and not new versions of your mods.' },
];

export function archStoryMarkdown() {
  return archStory.map(({ title, text }, i) => `${i + 1}. ${title}. ${text}`).join('\n');
}
