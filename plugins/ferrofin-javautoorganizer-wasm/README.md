# JavautoOrganizer WASM plugin

This crate implements the Ferrofin ferrofin:plugin@0.6.0 metadata provider
world. It recognizes JAV catalog numbers, combines JavDB, R18.dev, JavBus and
optional MetaTube results, and returns metadata plus artwork candidates.

Artwork is returned through artwork-candidates-v2. The host downloads and
persists each URL, then applies the bounded resize, crop and watermark plan.
The guest does not access media paths, write NFO files, or write image files.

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
