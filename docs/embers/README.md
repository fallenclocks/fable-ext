# Embers for the homepage arch

The embers on the [fablex.dev](https://fablex.dev) homepage are written in [Blood](https://blood-lang.org) and compiled to
WebAssembly. `embers.blood` does all of it: the wind, the particles and every pixel. `src/components/ArchEmbers.astro`
loads the module after the page, shows its pixels on a canvas over the arch, and passes in the mouse.

The still picture stays underneath. It is all you see with reduced motion or data saving turned on, without WebAssembly,
on a device too slow for it, or if the module fails.

The site's build does not have the Blood compiler, so the compiled module is in git. After a change here, build it again
with Blood 0.0.28 (it also needs `clang` and `wasm-ld`):

```sh
cd docs/embers
blood test
blood build embers.root -o ../src/assets/embers.wasm --emit cdylib --target wasm32-unknown-unknown --opt 3
```

Blood is early and changes without backward compatibility, so a newer version may need edits to the source first.
