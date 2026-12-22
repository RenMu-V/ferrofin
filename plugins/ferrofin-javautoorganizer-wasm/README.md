# JavautoOrganizer WASM plugin

This crate implements the Ferrofin ferrofin:plugin@0.6.0 metadata provider
world. It recognizes JAV catalog numbers, combines JavDB, R18.dev, JavBus and
optional MetaTube results, and returns metadata plus artwork candidates.
Search and metadata titles put the catalog number before the scraped title,
for example HUNTC-402 A Japanese title.

Artwork is returned through artwork-candidates-v2. The host downloads and
persists each URL, then applies the bounded resize, crop and watermark plan.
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
All badge styles render at twice their previous size.
After changing the badge settings, replace the images on existing media items
to render with the new options.

OpenAI translation uses host origin credentials through http.post-json. The
legacy OpenAIAPIKey configuration key is accepted for migration and removed
from migrated output. Translation updates a fetched title, overview, studio,
series, and genres; the source title is retained as original_title. Empty
source fields remain empty. A custom HTTPS translation or MetaTube origin
requires an exact host origin grant and a service restart after saving.

Build on the build host with:

    cargo build --release --target wasm32-wasip2
    cargo test

The component is written to
target/wasm32-wasip2/release/ferrofin_javautoorganizer_wasm.wasm.
