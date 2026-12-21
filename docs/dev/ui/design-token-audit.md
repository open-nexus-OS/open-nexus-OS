<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Design-token audit — design `reference/tokens/` + `component-api.d.ts` vs. implementation

> **Superseded by RFC-0116 (TASK-0353 P2)** — a historical record: the names, scales and gaps below predate the one token set; the current vocabulary is `docs/dev/dsl/modifiers.md` and `docs/dev/ui/foundations/visual/token-reconciliation.md`.

Audit vom 2026-07-14 (Quelle: the design artifacts (design system)
+ `component-api.d.ts` gegen `userspace/ui/theme-tokens`, `resources/themes/base.nxtheme.toml`,
DSL-Registry). Die BEHOBENEN Punkte sind markiert; der Rest ist die offene Arbeitsliste.

## Behoben (2026-07-31, TASK-0314)

- **`.basis(n)` (modId 54)** — die fehlende Flexbox-Grundgröße. `.grow()`
  verteilte nur den ÜBERSCHUSS auf die gemessene Eigenbreite, deshalb wurde
  eine Tastenreihe `AC`/`7`/`8`/`9` bei KEINER Fenstergröße gleichmäßig
  geteilt. Nebenbefund und mitgefixt: der Grow-Pfad verwarf den unteilbaren
  Rest (bis zu `total_grow − 1` px als Rinne an der Schlusskante), während
  `place_grid` seinen längst verteilte — beide rechnen jetzt nach
  größtem Rest und kacheln exakt.
- **`.textFit(pct, min, max)` (modId 55)** — box-relative Typografie als
  CONTAINER-Modifier, vererbt an den Teilbaum. Kein „so groß wie passt":
  der Design kodiert ein VERHÄLTNIS (23 px Label in ~75 px Taste ≈ 30 %).
- **Type-Ramp erweitert**: 44 Regular + 52 Light (Latin). Vorher landete
  ALLES zwischen 30 und 72 px auf dem 36-px-Face, d. h. ein gefittetes Label
  hörte auf zu wachsen, sobald das Fenster es tat. Beide Sprossen wurden so
  gewählt, dass `nearest` KEIN bestehendes Token verschiebt (26 oder 30 hätten
  `xxl`/`xxxl` in Settings, Launcher und Shell still neu gerendert).
  Atlas: 4,44 → 4,60 MB von 5 MB.

## Offen / neu gefunden (2026-07-31)

- **`Button` verwirft Geometrie**: `.width/.height/.padding/.rounded/
  .material/.shadow/.border/.align` erreichen das Kit-Widget nicht
  (`registry/widgets.rs`); nur `label`, `.bg(danger|surfaceVariant)`,
  `.disabled`, `.fg`, `.textSize`, `.gap`, `.grow/.shrink/.basis` wirken.
  Design-Tasten sind damit nicht aus `Button` baubar — sie werden als
  `Stack { Text }` gebaut (wie die Shell-Tiles).
- **`Grid` ohne Zeilen-Tracks und ohne Spaltenverbund**: Spalten sind exakt
  gleiche 1fr-Tracks, Zeilen aber INHALTSHOCH. Für gleich hohe Zeilen und
  eine doppelt breite Taste wird `.basis(0).grow(n)` auf Stacks benutzt.
  Zurückgestellt, nicht vergessen.
- **Nicht gebackene Zeichen in `.nx`-Literalen**: `§ → ≤ ≥ ⋯ ─ ✕ ⅚` stehen in
  Quelltexten, sind aber weder in `EXTRAS` noch in einem i18n-Katalog — sie
  rendern heute als `?`.

## Behoben (2026-07-14)

- **Gradients als Primitiv**: `VisualStyle.background_gradient` + DSL `.bgGradient(top, bottom)`
  (modId 49, append-only) + Zeilen-Lerp im `scene_raster`-Painter. Nutzt: App-Icon-Artwork,
  Glass-Shine.
- **Glass-Shine wird gerendert**: `GlassSurface.edge` (edge_highlight_*) war token-only —
  jetzt komponiert `Mods::visual()` den Design-`--glass-shine` als vertikalen Verlauf
  tint⊕edge → tint auf jede Glass-Fläche ohne explizites `.bg`.
- **Radius-Skala**: `.rounded()` folgt jetzt der Design-Skala sm 6 / md 8 / lg 10 / xl 14 /
  xxl 16 (vorher 4/8/12/16).
- **DSL-Mappings ergänzt**: `warning/onWarning/info/onInfo/focusRing/shadow` (Farben),
  `xxl/xxxl/display` (Typo).
- **Blur-Layering**: Fenster-Glass-Backdrop-Cache wird invalidiert, wenn sich darunter
  Inhalt ändert (Desktop-Damage, Present eines überlappten Fensters, Drag) — Blur zeigt den
  echten Hintergrund statt des Wallpaper-Snapshots.
- **Shadows (Elevation)**: `ShadowLevel`-Skala auf die Design-Werte gezogen (md 0/4/12 .15 …
  2xl 0/25/50 .25), `.shadow(sm|md|lg|xl|xxl)` konsumiert sie jetzt (Mods → `VisualStyle.shadow`),
  und `scene_raster` malt den weichen Schatten analytisch pro Zeile (Rounded-Rect-SDF +
  linearer Falloff, One-Shot beim Re-Render). Demo: Stash-Floating-Actionbar `.shadow(lg)`.
- **Scrim + Destructive**: `ColorToken::{Scrim, Destructive, OnDestructive}` + TOML (`scrim`
  base #00000047 / dark #00000073) + DSL-Mapping.
- **Divider**: transluzente Hairline per Design (base `#0000001a`, dark `#ffffff1a`).
- **glassSubtle**: Border entfernt, Blur auf die sm-Stufe (8) — wie im Design.
- **glassWindow-Gradient**: `GlassSurface.tint_bottom` (TOML `tintBottomColor/-Alpha`) —
  der Fenster-Body rendert den 2-Stop-Design-Verlauf (hell `#f8f9fb@.94 → #eceef3@.90`,
  dunkel `#34363e@.82 → #20222a@.74`); Blur auf lg (40).
- **material(overlay)**: `GlassLevel::Overlay` + Wire `GLASS_OVERLAY=4` (append-only) +
  DSL-Mapping — das Overlay-Material ist aus Seiten nutzbar.
- **warningFg**: bleibt bewusst near-black (Amber + Weiß ≈ 2.1 Kontrast) — dieselbe
  dokumentierte a11y-Verschärfung wie `success`; im TOML kommentiert.

## Behoben (2026-07-26, RFC-0082 / TASK-0305)

- **Type-Ramp**: der gebackene Atlas trägt jetzt eine (Größe, Gewicht)-Leiter
  (13/16 Regular *Full*, 13/16/21 SemiBold + 21 Regular *Latin*, 36 SemiBold,
  120 Light *Digits*). `probe/paint.rs`'s `>= 15`-Schwelle ist weg;
  `FontSize::nearest(px, weight)` ist die eine, dokumentierte Auflösung
  (Größe schlägt Gewicht). CJK oberhalb 16 px fällt bewusst auf das 16-px-
  *Full*-Face zurück. 13/16 px sind **byte-identisch** geblieben.
- **`.fontWeight` / `.leading` / `.paddingTop|Bottom|Leading|
  Trailing` / `.border` / `.borderColor`** sind keine No-ops mehr.
  **KORREKTUR (2026-07-31):** `.textAlign` stand hier zu Unrecht.
  `TextStyle.text_align` wird gesetzt und von NIEMANDEM gelesen — weder in
  `userspace/ui/layout/src/**` noch im app-host-Painter. Zentrierung von Text
  kommt bis auf Weiteres vom Elternteil (`.align(center).justify(center)`).
- **Text-Shadow**: `.textShadow(none|soft|strong)` (modId 50) + zweiter
  `draw_text_row`-Pass. Bewusst OHNE Blur — der Zeilen-Painter hat keinen
  Offscreen-Puffer; die Token sind Emphase-Stufen, keine Radien.
- **Glas-Rand + Inset-Top-Shine**: `GlassSurface.border` wurde aus dem Theme
  aufgelöst und dann verworfen — jede Glasfläche im OS war randlos. Jetzt
  1-px-Hairline + `inset 0 1px 0` als echte Pixelzeile
  (`VisualStyle.inset_highlight`); der weiche Shine-Verlauf ist auf 15 % der
  `edgeHighlight`-Alpha gedeckelt, sonst bleicht der 0.60-Wert die Fläche.
- **EIN Glas-Rezept**: `Style::glass(level, tokens)` ist die einzige
  Definition. `Card`, `Banner`, `Toast`, `Avatar`, `TextField` (Pill) und der
  DSL-`.material()`-Pfad rufen sie — vorher hatte jedes Widget seine eigene
  Teilmenge (deshalb fehlte dem Card der Shine).
- **On-Glass-Rollen**: `onGlass`/`onGlassMuted`/`onGlassStrong` (die schon
  authorten `glassText*` sind jetzt echte `ColorToken`), `glassIcon`,
  `glassPlaceholder`, `glassFocus`, `glassFill`, `wallpaperTint`,
  `wallpaperVignette`, `textShadow`, `textShadowStrong`, `transparent`.
- **`.bgFade(top, bottom)`** (modId 51): Verlauf aus zwei Farb-Tokens, damit
  eine Vignette dem Theme folgt (`.bgGradient` bleibt hex-basiert, weil
  App-Icon-Artwork Daten sind).
- **Token-Argumente werden geprüft**: `.fg(oNSurface)` ist ein Compile-Fehler
  statt eines stummen No-ops (`registry::TOKEN_VOCABULARIES`).
- **Glas-Level nachgezogen**: `glassPanel`/`glassCard` tragen die Werte des
  Login-Designs (dark = dunkler Tint `#121214@.40` statt weißem Wash).

## Behoben (2026-07-28, TASK-0308 Phase 9 / Stash-Design-Parität)

- **Sechs Rollen waren authored-but-unreachable.** `divider`, `glassHover`,
  `glassActive`, `toggleOnBg`, `toggleOffBg` und `notifDot` standen seit dem
  ersten Token-Pass in JEDER `.nxtheme.toml`, hatten aber keinen Eintrag in
  `theme-tokens/build.rs::ROLES` — und dieses Table ist das Gate, nicht die
  TOML. Aus einer `.nx`-Seite waren sie damit unsagbar. Folge im Bild: jede
  Haarlinie in einem Glasfenster wurde mit `border` gemalt (dark `#262626`,
  OPAK) statt mit `divider` (`rgba(255,255,255,.10)`). Jetzt `ColorToken`,
  `COLOR_TOKENS`, `color_token` und `ROLES` — vier Listen, die
  `userspace/dsl/runtime/tests/token_vocabulary_lockstep.rs` gegeneinander
  hält (Bijektion, nicht nur Coverage).
- **`--glass-window-pane-*` und `--glass-window-bar-*` existieren.** Neue
  Material-Ebenen `glassWindowPane` (dark `#484a54@.48 → #34363e@.32`) und
  `glassWindowBar` in allen vier Themes. Vorher erbten Fenster-Panes
  `glassPanel` (dark `#121214@.40`, nahezu schwarz) — die richtige Ebene für
  eine Dock-Kachel auf dem Wallpaper, die falsche für eine Pane auf
  Fensterglas. Das Wire-Feld `glass_level` ist ein BLUR-BUCKET (windowd liest
  daraus nur den Radius; Tint/Shine/Rand malt app-host selbst), deshalb kosten
  die zwei Ebenen kein neues Wire-Symbol: `windowPane` fährt den 20er-Bucket,
  `windowBar` den 40er.
- **On-Glass-Alphas auf den Design gezogen.** `glassText{Primary,Secondary,
  Strong}` trugen `.95/.68/1.0` (dark `.95/.60/1.0`) — undokumentierte Drift,
  die die Primary/Secondary-Stufe einebnete. Jetzt die Design-Werte
  `.80/.40/.92` bzw. dark `.90/.45/.95`. Der HUE (blau-schwarz `#14141a` statt
  reinem Schwarz) bleibt die bewusste RFC-0082-Entscheidung.
- **`divider` in `light.nxtheme.toml` war opak** (`#d4d4d4`) und damit nur auf
  einer weißen Vollfläche richtig → `rgba(0,0,0,.10)` wie der Design.
- **Hover ist wieder eine Fläche**, nicht nur Bewegung: der Wash folgt dem
  `corner_radius` der Box, die das Control wirklich zeichnet — nicht der
  HANDLER-Box, die bei `Stack { Pill } on Tap` keinen hat („jeder gehoverte
  Kreis trug ein weißes Quadrat"). Gelöst über den Anker:
  `app-host/src/hover_wash.rs` (host-getestet, weil `probe/` nur für RISC-V
  baut) wählt das Kind, das die Wrapper-Box wirklich ausfüllt. Farbe
  `glassHover`. Seit RFC-0109 ist der Wash eine Wash-Ebene des Compositors
  (kein Neuzeichnen der App).

## Behoben (2026-07-29, Settings-Design Phase 0+1)

- **`Select` und `Breadcrumbs` sind aus dem DSL erreichbar.** Beide
  Kit-Crates (`userspace/ui/widgets/{select,breadcrumbs}`) waren als
  „DSL-emittable" gebaut, hatten aber keinen Runtime-Arm — die Settings-
  Enum-Zeilen mussten sie also nachbauen. Jetzt: Registry-Eintrag
  (`dsl/core/src/registry.rs`) + `match kind`-Arm
  (`dsl/runtime/src/registry/widgets.rs`). `Select` liefert wie dokumentiert
  nur den GESCHLOSSENEN Trigger; das Optionspanel bleibt ein
  App-`.overlay()`.
- **Akzentpalette 6 → 9** (`nexus-theme-tokens::ACCENT_PALETTE` + settingsd-
  Validator, beide append-only): teal/amber/graphite ergänzt, damit alle neun
  Swatches der Erscheinungsbild-Seite echt schalten. „Nexus Blau" ist der
  eingebaute Theme-Akzent und fährt weiter als `default` (Index 0).
- **17 Icon-Symbole** ergänzt (`[icons.symbols]`): die Zeilen-Glyphen des
  Settings-Designs (`wifi.slash`, `cylinder`, `iphone`, `keyboard`,
  `computermouse`, `printer`, `mic`, `bell.slash`, `textformat`, `clock`,
  `globe`, `person.2`, `shield`, `key`, `cpu`, `plus.magnifyingglass`,
  `slider.vertical.3`).

### Bewusste Nicht-Parität (Settings-Fenster)

| Design | Umsetzung | Grund |
|---|---|---|
| Modus „Automatisch" schaltet | Kachel wird gezeichnet und ist deaktiviert (gedimmt, nie gewählt, keine Fußnote) | `windowd::ThemeMode` ist `dark\|light` — es gibt keinen Auto-Modus zu setzen |
| Auto-Vorschau mit 105°-Kante | gerade Kante bei 50 % | Der Painter kennt nur vertikale Verläufe (Operator 2026-12-20) |
| Krumen einzeln anklickbar (`onNavigate`) | Trail zeigt den Pfad, ein Tap geht EINE Ebene hoch | Ein Widget = eine Node = ein Handler; per-Krume bräuchte Multi-Handler-Widgets |
| Icon-Stile über `mix-blend-mode` + Filter auf einem Quell-SVG | Die Rams-Rollen (Fläche, Rand, Tinte, Akzent, Grund) als Ebenen gebakt und je Stil nach den Formeln des Designs gefärbt (`icon-guidelines.md` §4) | Kein Blend-Modus im Painter; die Formeln ergeben dieselben Farben |
| Gruppenlabel 10,5 px | `xs` (11 px) | Kleinste gebackene Typstufe (wie TASK-0308) |
| Breakpoints 560/820 | Plattform-Tiers 640/1024 | ADR-0035, bereits entschieden |
| Akzent „Rot" `#d4183d` | Beide Rot: „Rot" `#ef4444` und „Karmin" `#d4183d` (Operator 2026-12-20, auch im Design ergänzt) | — |

## Offen — Token-Abweichungen

| Rolle | Design | Implementierung | Status |
|---|---|---|---|
| `success` | `#22c55e` | `#16a34a` | GEWOLLT (a11y, dokumentiert) |
| `warning-fg` | `#ffffff` | `#0a0a0a` | GEWOLLT (a11y, jetzt dokumentiert) |
| Blur-Skala | benannte Tokens sm 8/md 20/lg 40/xl 64 | per-Material `blurRadiusDp` (Werte auf Skalenstufen) + eine ZWEITE, hartkodierte Skala im Compositor (`scene.rs` Level→Radius) + eine DRITTE für Ganzfenster-Glas (`DARK_GLASS_BLUR_RADIUS`) | drei parallele Skalen; die Theme-Werte gewinnen nur mittelbar über die Bucket-Wahl |

## Offen — fehlende Primitives

- **Per-Seite-Borders im DSL** (Sidebar right-border, pane-border; `EdgeBorder` kann es,
  es fehlen die Modifier). Die Material-Border-Farben für window-pane (`.07`) und
  bar (`.95`) tragen jetzt die Ebenen selbst; chip (`.09`) und icon (`.20`) fehlen
  weiterhin — der App-Chip im Fenster-Chrome fährt ersatzweise `glassSubtle`.
- **Mehrlagige Material-Schatten** (window: `0 30px 60px .30` PLUS einer
  inset-Lage): die Elevation-Skala und die inset-Top-Linie existieren jetzt
  einzeln, aber nicht als frei stapelbare Schatten-Liste.
- **Icon/Dock-Sonderschatten** (`--shadow-icon`, `--shadow-dock-*`).
  `--glass-label-shadow` ist als `.textShadow(strong)` abgedeckt.
- **Echter Gauß-Textschatten** (`0 2px 24px`): braucht einen Offscreen-Pass;
  der Zeilen-Painter kann heute nur den 1-px-Versatz.
- **Buchstabenabstand / tabellarische Ziffern als Modifier**: das Hero-Face
  ist ungekernt mit einheitlicher Ziffernbreite gebacken (eine tickende Uhr
  wackelt nicht), aber `letter-spacing` hat weiterhin keinen Code-Pfad.

## Offen — Component-API (Design prop-basiert vs. DSL modifier-basiert)

Fehlende Komponenten: Segment, Stepper, Rating, RadioGroup, WheelPicker, DatePicker,
AppIcon (adaptiv), TextArea, Accordion, Pagination, Sidebar, SplitView, SubHeader,
TabBar, TreeView, ActionSheet, Alert, FAB, Menu, ContextMenu, Modal, Popover, Tooltip,
Refresher, SkeletonText — plus die Window-Familie als DSL-Komponenten (Widget-Crates existieren).
(`Select` und `Breadcrumbs` sind seit 2026-07-29 verdrahtet, siehe oben.)

Vorhandene mit Prop-Lücken: Button (variant glass/ghost/active), Card (variant-Auswahl),
Toggle (`label` ignoriert), TextField (icon/trailing/type — `error`/`helper`/`size`/
`variant` sind mit RFC-0082 verdrahtet), ListItem
(subtitle/trailing/chevron/destructive), List (Hairline-Divider, `inset`), Toolbar
(subtitle/leading/trailing/centerTitle), Badge (variant-Set).
