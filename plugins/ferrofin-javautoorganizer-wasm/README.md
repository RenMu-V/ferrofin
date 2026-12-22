# JavautoOrganizer WASM plugin

This crate implements the Ferrofin ferrofin:plugin@0.6.0 metadata provider
world. It recognizes JAV catalog numbers, combines JavDB, R18.dev and JavBus
results, and fills missing metadata from Jav321, DMM, 7mmtv, and optional
MetaTube. DMM must be enabled and have a Japan-egress proxy configured.
Search and metadata titles put the catalog number before the scraped title,
for example HUNTC-402 A Japanese title.

ThePornDB uses the JAV API at `https://api.theporndb.net`. Enter the API key
without a Bearer prefix in the source settings. The host sends it as an
Authorization Bearer token only to the exact API origin. The plugin checks
the catalog number on search results and detail responses. Without a key
it skips this source. The public configuration contains a credential ID.

Optional sources are Carib, FC2, FC2 Hub, Avbase, Airav.io, Freejavbt,
Javlibrary, Avmoo, Avsox, MGStage, HBOX.JP, MissAV, Madou, Madouqu and
Xiao_huang_shu. Enable individual sources as needed. They fill missing
metadata in order and stop when the title, synopsis and poster are present.
FC2 and Carib use their respective catalog number formats. Some sites
require a valid session or a suitable regional proxy.

JavDB, Carib and Javlibrary have separate private Cookie fields. Paste
the Cookie request header value. Leave a field empty to retain it or use
its clear checkbox to remove it. JavDB uses its cookie before a legacy
Bearer token. The host shares a ten-second interval between JavDB metadata
requests across both hostnames, including searches, detail reads and retries.

Artwork is returned through artwork-candidates-v2. The host downloads and
persists each URL, then applies the bounded resize, crop and watermark plan.
For DMM video thumbnails (`ps.jpg`), both poster and landscape slots try the
matching full jacket (`pl.jpg`) first. The poster uses the front cover on the
right. The landscape keeps the full jacket. Automatic refresh can retry the
original thumbnail if the jacket download or decoding fails.
The guest does not access media paths, write NFO files, or write image files.

The artwork settings offer automatic badges and legacy fixed-text watermarks.
Automatic badges recognize subtitle markers, leak and crack markers, known
uncensored releases from the media filename and number. The 4K/8K badges
use the main video stream's FFmpeg probe dimensions supplied by the host,
including those of resolved STRM targets. Without probe dimensions, the
resolution badges are omitted. Eligible 2K footage shares the 4K badge, and
1920×1080 footage has no resolution badge.
The six layout styles support independent badge filters, configurable
placement, and optional thumbnail marking. Settings provide live poster and
thumbnail previews. Five fonts are built in. A custom font is selected in the
browser, which saves a compact raster of the badge glyphs with the settings.
All six automatic badge styles use the same reduced artwork scaling, and stay
within about 31% of the image width and 22% of its height.
After changing the badge settings, replace the images on existing media items
to render with the new options.

OpenAI translation uses host origin credentials through http.post-json. The
legacy OpenAIAPIKey configuration key is accepted for migration and removed
from migrated output. Translation updates a fetched title, overview, studio,
series, and genres; the source title is retained as original_title. Empty
source fields remain empty. A custom HTTPS translation or MetaTube origin
requires an exact host origin grant and a service restart after saving.
Google fallback also translates genres and series. Unavailable translations
leave the source values in place.

Each catalog source can use its own HTTP(S) proxy from the settings page.
Proxy URLs are saved in the server's private plugin data and apply only to
the configured HTTPS origin. Restart Ferrofin after proxy changes.

Build on the build host with:

    cargo build --release --target wasm32-wasip2
    cargo test

The component is written to
target/wasm32-wasip2/release/ferrofin_javautoorganizer_wasm.wasm.
