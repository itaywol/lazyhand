# Lazyhand landing page

`website/` is a standalone static site. Serve it over HTTP, with no build or
runtime dependencies:

```sh
python3 -m http.server 5173 --directory website
```

Open <http://localhost:5173/>. Publish only the contents of `website/` over
HTTPS so browser clipboard access works. The invoice run is an interactive
simulation; it does not read files or transmit approvals. The local font files
are Latin subsets of the Google Fonts families, with licenses in `fonts/`.

The SVG graph and canvas rig share coordinates relative to the install bar
on desktop and the illustration's center on mobile. Wrist anchors in
`mascot.js` are in original sprite pixels. Keep the transparent padding and
scale when replacing artwork.

## Browser checks

From the repository root run `python3 -m http.server 5174 --bind 127.0.0.1`
and open <http://127.0.0.1:5174/scripts/test-website.html>. Run once with
normal motion and once with reduced motion; both should report `PASS`.
Check the clipboard on the standalone page, and move the pointer near the
mascot to check tracking and glove poses. Before release, verify the public
installer URLs: the macOS/Linux command uses `lazyhand-ai/lazyhand`, while
the other commands refer to `itaywol/lazyhand`.
