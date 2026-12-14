# Lichtsaal design studies

The projector greets people as they enter the room. Once someone shares a title, the artwork takes over. Keep film effects away from playback, subtitle timing and text entry.

## Pairing

[Preview the move into the screen and back to the projector](Lichtsaal-Home.mp4). This animation uses the app’s layer masks, camera coordinates and timing with a simulated shared screen. In the app, the live browser or decoded video occupies that space. The projector stays home until someone explicitly shares or starts playback.

[Watch the second projector study](Lichtsaal-Reel-02.mp4). The soundtrack and animated film transport run for 12 seconds. The film wraps onto the spools behind the spokes. Light builds from a view of the empty theatre, with a bright lamp strike and softer flicker after the countdown.

The QR in the study encodes “Lichtsaal | Pairing preview”. It cannot connect to a server. The app renders its live QR and manual pairing details separately from the artwork. The intro is silent and skips ahead for invitations and Reduce Motion. Run `design/pairing/plates.sh` to rebuild the two background images embedded in the Mac app.

Run `design/pairing/render.sh` on macOS with Clang, Python 3 and FFmpeg to recreate the clip. The check compares all module centres against the sample QR in every pairing frame.

## Phone and TV

Download [the offline comparison](Lichtsaal-Screen-Review.html) and open it in a browser. Use the menu or arrow keys to visit 24 phone states and three TV studies. The phones use frozen Vue markup with fictional data from before the name change. Both native TV layouts are sketches. No screen sends player commands.

- Use the high-contrast serif for title cards and film names. Keep the system font for instructions, episode lists, timestamps and controls.
- Keep the art in color. Use warm black behind it, ivory for the primary transport control and vermilion for progress and selected icons.
- Preserve the four tabs, search dock, private browsing and Kodi directional pad. Give movie details the most space, with full-width art and a clear Resume action.
- Keep status information explicit. Save the projector, grain and scratches for the initial welcome.

To edit the study, use `design/screens/style.css` for the proposed theme and `design/screens/review.html` for the comparison and TV sketches. From that directory run `node build.mjs && node verify.mjs`. These studies are separate from the production build.

## Earlier concepts

The [name studies](concepts/identities.png), [neon entrance](concepts/neon.png), [velvet curtains](concepts/curtains.png), [lettering](concepts/lettering.png) and [projector still](concepts/projector.png) document the alternatives explored before this version.
