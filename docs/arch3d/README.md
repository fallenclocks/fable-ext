# The arch on the homepage

The 3D arch on the [fablex.dev](https://fablex.dev) homepage is written in [Blood](https://blood-lang.org) and compiled
to WebAssembly. Blood makes every shape, the stone texture and the carved symbols. It also runs the camera, the timing,
the captions and the sparks.

| File | What it does |
| :--- | :--- |
| `src/shapes.blood`, `things.blood` | The stones, keystone, ground and castle; where trees, grass and flowers go |
| `src/noise.blood` | The stone texture and the symbols |
| `src/scene.blood`, `sparks.blood` | What happens at each point of the scroll |
| `src/arch.blood` | The functions the page can call |
| `../src/components/arch/gpu.js`, `shaders.js` | Hand Blood's numbers to the graphics card and draw them (WebGL 2) |
| `../src/components/arch/ArchStory.astro` | The page's part: text, buttons and still pictures |
| `../src/lib/arch-story.mjs` | The words, also used in the Markdown copy of the homepage |

The text and a still picture come first. The code loads once the page is idle, and drawing starts when the visitor
moves, taps or scrolls. The still version stays with reduced motion or data saving turned on, without JavaScript or
WebGL 2, and on a computer without a graphics card. To see the 3D version on such a computer, set
`window.archTest = true` before the page loads. The still pictures in `../src/assets/arch` are screenshots of the first
and last step, so take new ones when the look changes.

Cloudflare builds the site and does not have the Blood compiler, so the compiled file is in git. You don't have to build
it yourself: when a pull request changes this folder, `.github/workflows/arch.yml` tests the source, compiles it and
commits the new file to the pull request.

To try a change on your own machine, run `docs/arch3d/build.sh`. It needs `clang` and `wasm-ld`. On Linux x86-64 it
downloads the right version of Blood. Elsewhere, install that version first. Your file can differ from CI's, because
Clang versions differ. CI's is the one that ends up in git.

Blood is early and changes without backward compatibility, so `build.sh` pins one version. A newer one may need edits to
the source.
