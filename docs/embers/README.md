# Embers for the homepage arch

The embers on the [fablex.dev](https://fablex.dev) homepage are written in [Blood](https://blood-lang.org) and compiled to
WebAssembly. `embers.blood` does all of it: the wind, the particles and every pixel. `src/components/ArchEmbers.astro`
loads the module after the page, shows its pixels on a canvas over the arch, and passes in the mouse.

The still picture stays underneath. It is all you see with reduced motion or data saving turned on, without WebAssembly,
on a device too slow for it, or if the module fails.

Cloudflare builds the site and does not have the Blood compiler, so the compiled module is in git. You don't have to
build it yourself: when a pull request changes this folder, `.github/workflows/embers.yml` tests the source, compiles it
and commits the new module to the pull request.

To try a change on your own machine, run `docs/embers/build.sh`. It needs `clang` and `wasm-ld`. On Linux x86-64 it
downloads the right version of Blood; elsewhere, install that version first.
Your file can differ from CI's, because Clang versions differ. CI's is the one that ends up in git.

Blood is early and changes without backward compatibility, so `build.sh` pins one version. A newer one may need edits to
the source.
