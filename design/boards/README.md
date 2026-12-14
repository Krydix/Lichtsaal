# TV boards

An assistant can put an A2UI surface on the TV. Lichtsaal draws it as a projected newspaper page: the lit screen of the pairing view, with the stark silhouettes of a shadow play. `board.jpg` is the reference. `mock.html` and `mock.css` are the browser study it was shot from; they are not part of the build.

Protocol reference: A2UI v1.0, <https://a2ui.org/specification/v1.0-a2ui/>, and its basic catalog v1.

## Page

All lengths are in units `u` = page width / 1920, so the reference is pixel-exact at 1920×1080. Use `min(w/1920, h/1080)` and centre the page.

| Token                 | Value                                                                        |
| --------------------- | ---------------------------------------------------------------------------- |
| Paper                 | `#e9e7e0`                                                                    |
| Ink                   | `#0b0b0a`                                                                    |
| Fog, secondary text   | `#55534e`                                                                    |
| Mist, far silhouettes | `#a9a69f`; mid layer `#5f5d58`                                               |
| Page padding          | 44 top, 84 sides, 40 bottom                                                  |
| Grain                 | The existing film grain plate over the whole page                            |
| Vignette              | Transparent to 52% of the radius, 20% black at 82%, 62% black in the corners |

The page never tints toward colour. It ignores the camera's `mono` value because it is already monochrome.

### Furniture drawn by Lichtsaal

- **Folio line** at the top. Left: the date, such as "Monday, 14 December 2026". Centre: "Lichtsaal" in Bodoni Moda Black, 30. Right: "As of 23:25", the local time of the last message applied to the surface. Left and right are Jost Medium 19, capitals, tracking 0.2 em, in Fog.
- **Oxford rule** 12 below it: a 5 rule, a 4 gap, a 1 rule, full width, in Ink.
- **Ground** along the bottom edge: `crates/app/assets/ground.svg`, full width, anchored to the bottom, 400 tall at 1920 wide. Content keeps 118 clear above the bottom edge so text never runs into the grass.
- The component tree starts 26 below the rule.

## Type

Three open licensed families ship in `crates/app/assets/fonts` and are registered at start, so every platform draws the same page.

| Text               | Face                | Size   | Notes                                                                                                              |
| ------------------ | ------------------- | ------ | ------------------------------------------------------------------------------------------------------------------ |
| `#`                | Bodoni Moda Black   | 118    | Line height 0.95, tracking −0.015 em                                                                               |
| `##`               | Bodoni Moda Bold    | 64     | Line height 1.02                                                                                                   |
| `###`              | Bodoni Moda Bold    | 42     | Line height 1.08                                                                                                   |
| `####`             | Jost SemiBold       | 22     | Capitals, tracking 0.24 em                                                                                         |
| `#####`            | Jost Medium         | 19     | Capitals, tracking 0.2 em, Fog                                                                                     |
| body               | Newsreader Regular  | 30     | Line height 1.3                                                                                                    |
| `variant: caption` | Newsreader Italic   | 24     | Fog                                                                                                                |
| `**bold**`         | Newsreader SemiBold |        |                                                                                                                    |
| `*italic*`         | Newsreader Italic   |        |                                                                                                                    |
| `` `code` ``       | Jost SemiBold       | 0.8 em | Inverted chip: Ink ground, Paper text, padding 3 × 10, minimum width 2.8 em, centred. For line numbers such as U8. |

Numbers use tabular figures where the face has them. Nothing on the page is smaller than 19.

## Components

Structural containers add no padding or margin of their own.

| Component | Drawing                                                                                                                                                                                                                |
| --------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Row       | Flex row, gap 40. `justify`, `align` and children's `weight` map to flex.                                                                                                                                              |
| Column    | Flex column, gap 14.                                                                                                                                                                                                   |
| List      | Vertical: each child padded 13 top and bottom; a 2 Ink rule above the first and below the last, a 1 rule at 55% Ink between. Horizontal: a Row with gap 28. Lists do not scroll; children that do not fit are clipped. |
| Card      | A boxed notice: 2 Ink border, 5 padding, then a 1 Ink border with padding 22 × 28. Its child is laid out as a Column with gap 12. A Card that is the root draws no box.                                                |
| Divider   | Horizontal: a 1 Ink rule. Vertical: a 1 Ink rule stretched to the row's height, a column rule.                                                                                                                         |
| Icon      | An Ink silhouette, 1.25 em of the surrounding body size (38), filled.                                                                                                                                                  |
| Image     | Greyscale, 1 Ink border, `fit` mapped to object fit. Variants: icon 38, avatar 72 round, smallFeature 160, mediumFeature full width × 250, largeFeature full width × 400, header full width × 220.                     |

Text wraps inside its container. A page that is too tall is clipped at the ground; it does not scroll.
