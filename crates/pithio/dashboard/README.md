# Build the local dashboard

The navigation, Overview and Setup use React. The other screens use the existing dashboard HTML and JavaScript. Rust embeds both the generated bundle and the CSS in the served page. The dashboard loads entirely from localhost. Cargo and the shipped binary require no Node installation.

Run `npm ci`, `npm run build` and `npm run check` from this directory after editing the React source. Commit the generated `../src/dashboard/dashboard-overview.js` with its source. Opening `../src/dashboard/dashboard.html` directly shows labeled sample data for layout review.

The overview uses UTC meter history. A line chart shows original tool tokens and the tokens agents read, including unchanged outputs. Hover, tap or move through points with the arrow keys to see original, read and saved token counts. All-time history is grouped into at most 30 time intervals while preserving full totals. Estimated savings use the selected rate from the bundled price table. Under **Tokens saved**, a second number counts the tokens kept out of later calls when `pithio proxy --shrink` sent a shortened result again; it comes from the call log and is not part of the total.

Activity searches the full savings log by tool, source or method and loads 40 rows per page. It compares stored originals and compressed views and labels reconstructed previews. Usage loads independently of Overview, showing recorded model counts and estimates at API list prices, 12 models per page. **Analyze spend** runs the more expensive content-based diagnosis on demand. Setup shows copyable commands: `pithio setup` for every agent on the computer, `pithio setup <agent>` for one, the matching `pithio remove` commands and `pithio doctor`. Storage deletion and audit have command-line entry points.

The local server indexes complete log records in memory during the first read and scans appended bytes on refresh. A server restart rebuilds the index. Neither the index nor dashboard requests send session contents to any external service. See `results/gain/README.md` for measurements.

The dashboard uses the pithio website's logo, palette and fonts. Instrument Sans and IBM Plex Mono load locally and are distributed under their respective SIL Open Font Licenses. [Instrument Sans license](Instrument-Sans-OFL.txt) · [IBM Plex Mono license](IBM-Plex-Mono-OFL.txt)
