# Red Guild Cloak

Replaces the hero's cloak texture. There is no code: the whole mod is a manifest and one texture.

- `assets/Media/Characters/Hero/cloak_diffuse.swatchbin` replaces the game's file with that path.
  The path is a placeholder until the game is out.
- `src/cloak.png` is the picture it was made from, original artwork made for this example.
  `fablex pack` leaves `src/` out of the download.

After you edit the picture, export it as `src/cloak.dds` with mipmaps and pack it again:

```bash
fablex texture pack src/cloak.dds --srgb -o assets/Media/Characters/Hero/cloak_diffuse.swatchbin
fablex texture check .
```

The steps are explained in [Your first texture swap](https://fablex.dev/tutorials/first-texture-swap/).
