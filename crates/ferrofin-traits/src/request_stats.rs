//! Pure HTTP route classifier for client request frequency analytics.
//!
//! Normalizes raw Jellyfin/Emby HTTP paths into bounded, human-readable
//! endpoint templates and functional categories (`login`, `library`,
//! `item_detail`, `playback`, `images`, `other`), while extracting any target
//! item or library UUID so live action bursts can be attributed to a specific
//! movie or library.

use ferrofin_model::playback_stats::RequestCategory;
use uuid::Uuid;

/// Normalized classification of a single HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedRequest {
    /// Functional scenario category.
    pub category: RequestCategory,
    /// Bounded method + normalized route template (e.g. `POST /Items/{id}/PlaybackInfo`).
    pub endpoint: String,
    /// Target media item or library UUID when present in path or query (`ParentId`).
    pub target_item_id: Option<Uuid>,
    /// Whether the route belongs to a known Jellyfin client scenario rather than
    /// a generic fallback (used to avoid recording random anonymous 404 scans).
    pub is_known_client_route: bool,
}

/// Parses a hyphenated or 32-hex Jellyfin/Emby GUID segment.
fn parse_guid(segment: &str) -> Option<Uuid> {
    Uuid::parse_str(segment.trim()).ok()
}

/// Returns `true` when a path segment looks like an ID (GUID or pure digits).
fn is_id_segment(segment: &str) -> bool {
    parse_guid(segment).is_some()
        || (!segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()))
}

/// Extracts a case-insensitive query parameter value from a raw query string.
fn query_param<'a>(query: Option<&'a str>, name_lower: &str) -> Option<&'a str> {
    let raw = query?;
    for pair in raw.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case(name_lower) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Normalizes an image type segment to a bounded canonical label.
fn canonical_image_type(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "primary" => "Primary",
        "backdrop" => "Backdrop",
        "thumb" => "Thumb",
        "logo" => "Logo",
        "banner" => "Banner",
        "chapter" => "Chapter",
        "art" => "Art",
        "disc" => "Disc",
        _ => "Other",
    }
}

/// Classifies an incoming HTTP request for request frequency analytics.
///
/// Returns `None` for non-client traffic that must never pollute analytics
/// (CORS preflight `OPTIONS`, health probes, metrics, static web assets,
/// Swagger/OpenAPI docs, and Ferrofin's own admin endpoints).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn classify_request(
    method: &str,
    path: &str,
    query: Option<&str>,
) -> Option<ClassifiedRequest> {
    let method_upper = method.to_ascii_uppercase();
    if method_upper == "OPTIONS" {
        return None;
    }

    let mut segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return None;
    }
    // Strip optional `/emby` or `/jellyfin` compatibility prefixes.
    if segs[0].eq_ignore_ascii_case("emby") || segs[0].eq_ignore_ascii_case("jellyfin") {
        segs.remove(0);
        if segs.is_empty() {
            return None;
        }
    }

    let s0 = segs[0].to_ascii_lowercase();
    let s1 = segs.get(1).map(|s| s.to_ascii_lowercase());
    let s2 = segs.get(2).map(|s| s.to_ascii_lowercase());

    // Ignore operational, static web UI, docs, and Ferrofin admin routes.
    if matches!(
        s0.as_str(),
        "health"
            | "metrics"
            | "web"
            | "ferrofin"
            | "swagger"
            | "api-docs"
            | "openapi.json"
            | "favicon.ico"
            | "robots.txt"
            | "socket"
    ) {
        return None;
    }

    // 1. Images & artwork (`/{Scope}/{id}/Images/{Type}...`).
    if let Some(img_pos) = segs.iter().position(|s| s.eq_ignore_ascii_case("images")) {
        let scope = match s0.as_str() {
            "items" => "Items",
            "users" => "Users",
            "artists" => "Artists",
            "genres" | "musicgenres" => "Genres",
            "studios" => "Studios",
            "persons" => "Persons",
            _ => "Items",
        };
        let img_type = segs
            .get(img_pos + 1)
            .map_or("Primary", |t| canonical_image_type(t));
        let target_item_id = if scope == "Items" {
            segs.get(1).and_then(|id| parse_guid(id))
        } else {
            None
        };
        return Some(ClassifiedRequest {
            category: RequestCategory::Images,
            endpoint: format!("{method_upper} /{scope}/{{id}}/Images/{img_type}"),
            target_item_id,
            is_known_client_route: true,
        });
    }

    // 2. Playback, streaming, HLS segments, subtitles, and playstate reporting.
    if s0 == "videos" {
        let target_item_id = segs.get(1).and_then(|id| parse_guid(id));
        if s1.as_deref() == Some("activeencodings") {
            return Some(ClassifiedRequest {
                category: RequestCategory::Playback,
                endpoint: format!("{method_upper} /Videos/ActiveEncodings"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        let sub = s2.as_deref().unwrap_or("");
        let last = segs
            .last()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let endpoint = if segs.iter().any(|s| s.eq_ignore_ascii_case("subtitles")) {
            format!("{method_upper} /Videos/{{id}}/Subtitles")
        } else if sub == "additionalparts" {
            format!("{method_upper} /Videos/{{id}}/AdditionalParts")
        } else if sub.starts_with("stream") {
            format!("{method_upper} /Videos/{{id}}/stream")
        } else if last.ends_with(".m3u8") {
            format!("{method_upper} /Videos/{{id}}/hls.m3u8")
        } else if sub.starts_with("hls")
            || last.ends_with(".ts")
            || last.ends_with(".m4s")
            || last.ends_with(".mp4")
        {
            format!("{method_upper} /Videos/{{id}}/hls-segment")
        } else {
            format!("{method_upper} /Videos/{{id}}/stream")
        };
        return Some(ClassifiedRequest {
            category: RequestCategory::Playback,
            endpoint,
            target_item_id,
            is_known_client_route: true,
        });
    }

    if s0 == "audio" {
        let target_item_id = segs.get(1).and_then(|id| parse_guid(id));
        return Some(ClassifiedRequest {
            category: RequestCategory::Playback,
            endpoint: format!("{method_upper} /Audio/{{id}}/stream"),
            target_item_id,
            is_known_client_route: true,
        });
    }

    if s0 == "livestreams" {
        return Some(ClassifiedRequest {
            category: RequestCategory::Playback,
            endpoint: format!("{method_upper} /LiveStreams"),
            target_item_id: None,
            is_known_client_route: true,
        });
    }

    if s0 == "mediasegments" {
        let target_item_id = segs.get(1).and_then(|id| parse_guid(id));
        return Some(ClassifiedRequest {
            category: RequestCategory::Playback,
            endpoint: format!("{method_upper} /MediaSegments/{{id}}"),
            target_item_id,
            is_known_client_route: true,
        });
    }

    if s0 == "sessions" {
        if s1.as_deref() == Some("playing") {
            let endpoint = match s2.as_deref() {
                None => format!("{method_upper} /Sessions/Playing"),
                Some("progress") => format!("{method_upper} /Sessions/Playing/Progress"),
                Some("stopped") => format!("{method_upper} /Sessions/Playing/Stopped"),
                Some("ping") => format!("{method_upper} /Sessions/Playing/Ping"),
                Some(_) => format!("{method_upper} /Sessions/Playing"),
            };
            return Some(ClassifiedRequest {
                category: RequestCategory::Playback,
                endpoint,
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        let endpoint = match s1.as_deref() {
            Some("capabilities") => format!("{method_upper} /Sessions/Capabilities"),
            Some("logout") => format!("{method_upper} /Sessions/Logout"),
            None => format!("{method_upper} /Sessions"),
            Some(_) => format!("{method_upper} /Sessions/{{action}}"),
        };
        return Some(ClassifiedRequest {
            category: RequestCategory::Login,
            endpoint,
            target_item_id: None,
            is_known_client_route: true,
        });
    }

    if s0 == "playingitems" {
        let target_item_id = segs.get(1).and_then(|id| parse_guid(id));
        return Some(ClassifiedRequest {
            category: RequestCategory::Playback,
            endpoint: format!("{method_upper} /PlayingItems/{{id}}"),
            target_item_id,
            is_known_client_route: true,
        });
    }

    // 3. `/Users/...` routes span login, library browsing, item detail, and playstate.
    if s0 == "users" {
        match s1.as_deref() {
            Some("authenticatebyname") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Login,
                    endpoint: format!("{method_upper} /Users/AuthenticateByName"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some("authenticatewithquickconnect") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Login,
                    endpoint: format!("{method_upper} /Users/AuthenticateWithQuickConnect"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some("me") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Login,
                    endpoint: format!("{method_upper} /Users/Me"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some("public") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Login,
                    endpoint: format!("{method_upper} /Users/Public"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some(_) if segs.len() == 2 => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Login,
                    endpoint: format!("{method_upper} /Users/{{id}}"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            _ => {}
        }

        match s2.as_deref() {
            Some("views") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Library,
                    endpoint: format!("{method_upper} /Users/{{id}}/Views"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some("groupingoptions") => {
                return Some(ClassifiedRequest {
                    category: RequestCategory::Library,
                    endpoint: format!("{method_upper} /Users/{{id}}/GroupingOptions"),
                    target_item_id: None,
                    is_known_client_route: true,
                });
            }
            Some("playingitems") => {
                let target_item_id = segs.get(3).and_then(|id| parse_guid(id));
                return Some(ClassifiedRequest {
                    category: RequestCategory::Playback,
                    endpoint: format!("{method_upper} /PlayingItems/{{id}}"),
                    target_item_id,
                    is_known_client_route: true,
                });
            }
            Some("items") => {
                return Some(classify_items_subpath(&method_upper, &segs[3..], query));
            }
            Some("playeditems") => {
                let target_item_id = segs.get(3).and_then(|id| parse_guid(id));
                return Some(ClassifiedRequest {
                    category: RequestCategory::Other,
                    endpoint: format!("{method_upper} /Users/{{id}}/PlayedItems"),
                    target_item_id,
                    is_known_client_route: true,
                });
            }
            Some("favoriteitems") => {
                let target_item_id = segs.get(3).and_then(|id| parse_guid(id));
                return Some(ClassifiedRequest {
                    category: RequestCategory::Other,
                    endpoint: format!("{method_upper} /Users/{{id}}/FavoriteItems"),
                    target_item_id,
                    is_known_client_route: true,
                });
            }
            _ => {}
        }
    }

    // 4. Direct `/Items/...` and `/UserItems/...` routes.
    if s0 == "items" {
        return Some(classify_items_subpath(&method_upper, &segs[1..], query));
    }

    if s0 == "useritems" {
        if s1.as_deref() == Some("resume") {
            let parent_id = query_param(query, "parentid").and_then(parse_guid);
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Resume"),
                target_item_id: parent_id,
                is_known_client_route: true,
            });
        }
        if let Some(item_id) = segs.get(1).and_then(|id| parse_guid(id)) {
            let endpoint = match s2.as_deref() {
                Some("userdata") => format!("{method_upper} /UserItems/{{id}}/UserData"),
                _ => format!("{method_upper} /UserItems/{{id}}"),
            };
            return Some(ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint,
                target_item_id: Some(item_id),
                is_known_client_route: true,
            });
        }
    }

    // 5. Login / bootstrap endpoints outside `/Users`.
    match s0.as_str() {
        "quickconnect" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint: format!("{method_upper} /QuickConnect"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "system" => {
            let endpoint = match s1.as_deref() {
                Some("info") => format!("{method_upper} /System/Info"),
                Some("ping") => format!("{method_upper} /System/Ping"),
                Some("endpoint") => format!("{method_upper} /System/Endpoint"),
                _ => format!("{method_upper} /System"),
            };
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint,
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "displaypreferences" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint: format!("{method_upper} /DisplayPreferences"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "branding" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint: format!("{method_upper} /Branding"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "localization" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint: format!("{method_upper} /Localization"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "devices" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Login,
                endpoint: format!("{method_upper} /Devices"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        _ => {}
    }

    // 6. Library browsing & discovery endpoints outside `/Items`.
    match s0.as_str() {
        "userviews" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Users/{{id}}/Views"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "shows" => {
            let target_item_id = segs.get(1).and_then(|id| parse_guid(id));
            let endpoint = match (s1.as_deref(), s2.as_deref()) {
                (Some("nextup"), _) => format!("{method_upper} /Shows/NextUp"),
                (Some("upcoming"), _) => format!("{method_upper} /Shows/Upcoming"),
                (_, Some("seasons")) => format!("{method_upper} /Shows/{{id}}/Seasons"),
                (_, Some("episodes")) => format!("{method_upper} /Shows/{{id}}/Episodes"),
                (_, Some("similar")) => {
                    return Some(ClassifiedRequest {
                        category: RequestCategory::ItemDetail,
                        endpoint: format!("{method_upper} /Items/{{id}}/Similar"),
                        target_item_id,
                        is_known_client_route: true,
                    });
                }
                _ => format!("{method_upper} /Shows"),
            };
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint,
                target_item_id,
                is_known_client_route: true,
            });
        }
        "search" => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Search/Hints"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "movies" if s1.as_deref() == Some("recommendations") => {
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Movies/Recommendations"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        "genres" | "musicgenres" | "studios" | "persons" | "artists" | "years" | "collections"
        | "playlists" | "trailers" => {
            let title = capitalize_first(&s0);
            return Some(ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /{title}"),
                target_item_id: None,
                is_known_client_route: true,
            });
        }
        _ => {}
    }

    // 7. Generic fallback for authenticated other API requests.
    let mut normalized = String::with_capacity(32);
    normalized.push_str(&method_upper);
    normalized.push(' ');
    for seg in segs.iter().take(3) {
        normalized.push('/');
        if is_id_segment(seg) {
            normalized.push_str("{id}");
        } else {
            normalized.push_str(seg);
        }
    }
    if normalized.len() > 80 {
        normalized.truncate(80);
    }

    Some(ClassifiedRequest {
        category: RequestCategory::Other,
        endpoint: normalized,
        target_item_id: segs.get(1).and_then(|s| parse_guid(s)),
        is_known_client_route: false,
    })
}

fn classify_items_subpath(
    method_upper: &str,
    rest: &[&str],
    query: Option<&str>,
) -> ClassifiedRequest {
    let parent_id = query_param(query, "parentid").and_then(parse_guid);
    let has_search = query_param(query, "searchterm").is_some();

    if rest.is_empty() {
        let endpoint = if has_search {
            format!("{method_upper} /Items (Search)")
        } else if parent_id.is_some() {
            format!("{method_upper} /Items (Library)")
        } else {
            format!("{method_upper} /Items")
        };
        return ClassifiedRequest {
            category: RequestCategory::Library,
            endpoint,
            target_item_id: parent_id,
            is_known_client_route: true,
        };
    }

    let first = rest[0].to_ascii_lowercase();
    match first.as_str() {
        "latest" => {
            return ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Latest"),
                target_item_id: parent_id,
                is_known_client_route: true,
            };
        }
        "resume" => {
            return ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Resume"),
                target_item_id: parent_id,
                is_known_client_route: true,
            };
        }
        "filters" | "filters2" => {
            return ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Filters"),
                target_item_id: parent_id,
                is_known_client_route: true,
            };
        }
        "counts" => {
            return ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Counts"),
                target_item_id: None,
                is_known_client_route: true,
            };
        }
        "root" => {
            return ClassifiedRequest {
                category: RequestCategory::Library,
                endpoint: format!("{method_upper} /Items/Root"),
                target_item_id: None,
                is_known_client_route: true,
            };
        }
        _ => {}
    }

    if let Some(item_id) = parse_guid(rest[0]) {
        let sub = rest.get(1).map(|s| s.to_ascii_lowercase());
        return match sub.as_deref() {
            None => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("playbackinfo") => ClassifiedRequest {
                category: RequestCategory::Playback,
                endpoint: format!("{method_upper} /Items/{{id}}/PlaybackInfo"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("download" | "file") => ClassifiedRequest {
                category: RequestCategory::Playback,
                endpoint: format!("{method_upper} /Items/{{id}}/Download"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("similar") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/Similar"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("specialfeatures") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/SpecialFeatures"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("localtrailers") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/LocalTrailers"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("thememedia" | "themesongs" | "themevideos") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/ThemeMedia"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("intros") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/Intros"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some("ancestors") => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/Ancestors"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
            Some(_) => ClassifiedRequest {
                category: RequestCategory::ItemDetail,
                endpoint: format!("{method_upper} /Items/{{id}}/Sub"),
                target_item_id: Some(item_id),
                is_known_client_route: true,
            },
        };
    }

    ClassifiedRequest {
        category: RequestCategory::Library,
        endpoint: format!("{method_upper} /Items"),
        target_item_id: parent_id,
        is_known_client_route: true,
    }
}

fn capitalize_first(input: &str) -> String {
    let mut chars = input.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_internal_and_preflight_routes() {
        assert!(classify_request("OPTIONS", "/Items", None).is_none());
        assert!(classify_request("GET", "/health/ready", None).is_none());
        assert!(classify_request("GET", "/Ferrofin/Playback/Live", None).is_none());
        assert!(classify_request("GET", "/web/index.html", None).is_none());
    }

    #[test]
    fn classifies_login_library_playback_and_images() {
        let uid = Uuid::from_u128(0x11);
        let iid = Uuid::from_u128(0x22);
        let lib = Uuid::from_u128(0x33);

        let login = classify_request("POST", "/Users/AuthenticateByName", None).unwrap();
        assert_eq!(login.category, RequestCategory::Login);
        assert_eq!(login.endpoint, "POST /Users/AuthenticateByName");

        let views = classify_request("GET", &format!("/Users/{uid}/Views"), None).unwrap();
        assert_eq!(views.category, RequestCategory::Library);
        assert_eq!(views.endpoint, "GET /Users/{id}/Views");

        let list = classify_request(
            "GET",
            &format!("/Users/{uid}/Items"),
            Some(&format!("ParentId={lib}&Limit=50")),
        )
        .unwrap();
        assert_eq!(list.category, RequestCategory::Library);
        assert_eq!(list.endpoint, "GET /Items (Library)");
        assert_eq!(list.target_item_id, Some(lib));

        let detail = classify_request("GET", &format!("/Users/{uid}/Items/{iid}"), None).unwrap();
        assert_eq!(detail.category, RequestCategory::ItemDetail);
        assert_eq!(detail.endpoint, "GET /Items/{id}");
        assert_eq!(detail.target_item_id, Some(iid));

        let pb = classify_request("POST", &format!("/Items/{iid}/PlaybackInfo"), None).unwrap();
        assert_eq!(pb.category, RequestCategory::Playback);
        assert_eq!(pb.endpoint, "POST /Items/{id}/PlaybackInfo");
        assert_eq!(pb.target_item_id, Some(iid));

        let stream = classify_request("GET", &format!("/Videos/{iid}/stream.mp4"), None).unwrap();
        assert_eq!(stream.category, RequestCategory::Playback);
        assert_eq!(stream.endpoint, "GET /Videos/{id}/stream");
        assert_eq!(stream.target_item_id, Some(iid));

        let prog = classify_request("POST", "/Sessions/Playing/Progress", None).unwrap();
        assert_eq!(prog.category, RequestCategory::Playback);
        assert_eq!(prog.endpoint, "POST /Sessions/Playing/Progress");

        let img = classify_request("GET", &format!("/Items/{iid}/Images/Primary"), None).unwrap();
        assert_eq!(img.category, RequestCategory::Images);
        assert_eq!(img.endpoint, "GET /Items/{id}/Images/Primary");
        assert_eq!(img.target_item_id, Some(iid));
    }

    #[test]
    fn strips_emby_prefix_and_marks_unknown_fallback() {
        let auth = classify_request("POST", "/emby/Users/AuthenticateByName", None).unwrap();
        assert_eq!(auth.category, RequestCategory::Login);
        assert!(auth.is_known_client_route);

        let unknown = classify_request("GET", "/wp-login.php", None).unwrap();
        assert_eq!(unknown.category, RequestCategory::Other);
        assert!(!unknown.is_known_client_route);
    }
}
