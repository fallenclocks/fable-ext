---
title: Binary XML (.bxml) format
description: The ForzaTech binary XML layout FableExt reads and writes, and how attribute text maps to typed patch values.
---

ForzaTech stores many data tables as binary XML (`.bxml`). Some of its `.xml` files are plain text
instead, and [patches work on those too](/cookbook/tier1-patches-and-assets/#xml-files-in-plain-text).
FableExt reads and writes the layout
documented by the open-source [ForzaTools](https://github.com/Nenkai/ForzaTools) project (MIT).
The Rust codec in `fablex-formats` is an independent implementation.

## Layout

All integers are little-endian.

| Field | Type | Notes |
| :--- | :--- | :--- |
| magic | `[u8; 4]` | `BXML` |
| version | `u8` | `2` in Forza Horizon 5; FableExt reads `0` to `2` |
| string count | `i32` | |
| string table size | `i32` | Byte size of the string table |
| strings | `i16` length + bytes, repeated | Every tag, attribute name and attribute value |
| root flag | `u8` | Observed as `1`; preserved as read |
| root node | node | |

Each node is:

| Field | Type | Notes |
| :--- | :--- | :--- |
| flags | `u8` | `0x01` node, `0x02` has attributes, `0x04` has children |
| name | string index | |
| attribute count | `u8` | Only when flag `0x02` is set |
| attributes | name index + value index, repeated | |
| child count | `i16` | Only when flag `0x04` is set |
| children | node, repeated | |

A string index is a `u8` when the table has 255 strings or fewer, a `u16` up to 65,535, and a
`u32` beyond that.

## Values are text

The format has no numeric types: every attribute value is a string. For patching, FableExt
infers a typed view so numeric operations (`add`, `multiply`, `clamp`) work:

| Stored text | Patch view |
| :--- | :--- |
| `25`, `-3` | `i32` |
| `1.0`, `2.50`, `0.250`, `1e3` | `f32` |
| `true` / `false` | `bool` |
| `007`, `+5`, `0x10`, `inf`, `iron_sword` | `string` |

When writing a patched file, an attribute whose value a patch did not change keeps its exact
original text, so `2.50` stays `2.50`. A changed value is printed in the shortest form
(`5`, `2.75`). `fablex inspect --json` shows the typed view.

## Round trips

Reading a file and writing it back without changes gives identical bytes: FableExt keeps the
version byte, root flag, string-table order, attribute order and any unknown flag bits. Patched
documents keep the original order too, with new strings and attributes added at the end.
Patched nodes are matched to the original by their `id` or `name` attribute (falling back to
position among same-tag siblings), so inserting or removing a sibling does not shift another
node's flags or attribute order. A document written without an original uses version `2`.

## Needs confirmation on the real game

These points come from Forza Horizon 5 and have not been checked against Fable yet:

- Whether Fable ships `.bxml` at all, and which version byte it uses.
- String lengths are treated as UTF-8 byte counts. This matches for ASCII; non-ASCII text is
  unconfirmed.
- How the game writes vectors and hashes as text. FableExt writes `x,y,z` and `0x` plus 16 hex
  digits for values a patch creates.
