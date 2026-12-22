//! Hatena Bookmark entries and comments.

use super::*;

// ---------------------------------------------------------------------------
// 4. Hatena Bookmark (Collective-Intelligence Entry JSONLite API)
// ---------------------------------------------------------------------------

pub struct HatenaEntrySummary {
    pub entry_title: Option<String>,
    pub entry_url: String,
    pub eid: Option<String>,
    pub bookmark_count: u64,
    pub comment_count: usize,
    pub items: Vec<SocialItem>,
}

struct HatenaBookmarkItem<'a> {
    user: std::borrow::Cow<'a, str>,
    comment: String,
    timestamp: Option<std::borrow::Cow<'a, str>>,
    tags: Vec<String>,
}

pub fn parse_hatena_jsonlite(
    body: &str,
    target_url: &str,
    limit: usize,
    comments_only: bool,
) -> Result<HatenaEntrySummary, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(HatenaEntrySummary {
            entry_title: None,
            entry_url: target_url.to_owned(),
            eid: None,
            bookmark_count: 0,
            comment_count: 0,
            items: Vec::new(),
        });
    }

    let mut sc = crate::common::JsonScanner::new(trimmed);
    let mut entry_title: Option<String> = None;
    let mut entry_url_opt: Option<String> = None;
    let mut url_opt: Option<String> = None;
    let mut eid: Option<String> = None;
    let mut bookmark_count: u64 = 0;
    let mut total_comments: usize = 0;
    let mut raw_items: Vec<HatenaBookmarkItem<'_>> = Vec::with_capacity(limit.min(64));

    sc.read_object(|k, sc| {
        match k {
            "title" => entry_title = sc.next_opt_string()?.map(std::borrow::Cow::into_owned),
            "entry_url" => {
                entry_url_opt = sc.next_opt_string()?.map(std::borrow::Cow::into_owned);
            }
            "url" => url_opt = sc.next_opt_string()?.map(std::borrow::Cow::into_owned),
            "eid" => eid = sc.next_opt_id_string()?.map(std::borrow::Cow::into_owned),
            "count" => bookmark_count = sc.next_opt_u64()?.unwrap_or(0),
            "bookmarks" => {
                if sc.peek() == Some(b'[') {
                    sc.read_array(|sc| {
                        if sc.peek() != Some(b'{') {
                            sc.skip_value()?;
                            return Ok(());
                        }
                        let collect = raw_items.len() < limit;
                        let mut comment: Option<std::borrow::Cow<'_, str>> = None;
                        let mut user: Option<std::borrow::Cow<'_, str>> = None;
                        let mut timestamp: Option<std::borrow::Cow<'_, str>> = None;
                        let mut tags: Vec<String> = Vec::new();
                        sc.read_object(|bk, sc| {
                            match bk {
                                "comment" => comment = sc.next_opt_string()?,
                                "user" if collect => user = sc.next_opt_string()?,
                                "timestamp" if collect => timestamp = sc.next_opt_string()?,
                                "tags" if collect => {
                                    if sc.peek() == Some(b'[') {
                                        sc.read_array(|sc| {
                                            if let Some(t) = sc.next_opt_string()? {
                                                tags.push(t.into_owned());
                                            }
                                            Ok(())
                                        })?;
                                    } else {
                                        sc.skip_value()?;
                                    }
                                }
                                _ => sc.skip_value()?,
                            }
                            Ok(())
                        })?;
                        let comment_trimmed = comment.as_deref().unwrap_or("").trim();
                        if !comment_trimmed.is_empty() {
                            total_comments += 1;
                        } else if comments_only {
                            return Ok(());
                        }
                        if collect {
                            raw_items.push(HatenaBookmarkItem {
                                user: user.unwrap_or(std::borrow::Cow::Borrowed("anonymous")),
                                comment: comment_trimmed.to_owned(),
                                timestamp,
                                tags,
                            });
                        }
                        Ok(())
                    })?;
                } else {
                    sc.skip_value()?;
                }
            }
            _ => sc.skip_value()?,
        }
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Hatena Bookmark JSONLite response: {e}"),
            "Verify the Hatena endpoint or --base-url",
        )
    })?;

    let entry_url = entry_url_opt
        .or(url_opt)
        .unwrap_or_else(|| target_url.to_owned());
    let eid_prefix = eid.as_deref().unwrap_or("entry");
    let mut items = Vec::with_capacity(raw_items.len());
    for bm in raw_items {
        let user_str = bm.user.as_ref();
        let item_url = if let Some(ref e) = eid {
            format!("https://b.hatena.ne.jp/entry/{e}/comment/{user_str}")
        } else {
            entry_url.clone()
        };
        items.push(SocialItem {
            id: format!("{eid_prefix}:{user_str}"),
            platform: "hatena".to_owned(),
            url: item_url,
            author: Some(user_str.to_owned()),
            author_handle: Some(format!("id:{user_str}")),
            title: None,
            text: bm.comment,
            created_at: bm.timestamp.map(std::borrow::Cow::into_owned),
            tags: bm.tags,
            metrics: BTreeMap::new(),
            links: Vec::new(),
            ..Default::default()
        });
    }

    Ok(HatenaEntrySummary {
        entry_title,
        entry_url,
        eid,
        bookmark_count,
        comment_count: total_comments,
        items,
    })
}

pub(super) async fn run_hatena(
    cfg: &SocialConfig,
    target_url: &str,
    limit: usize,
    comments_only: bool,
) -> Result<Value, String> {
    let started = Instant::now();
    let base = resolve_base_url(
        cfg.base_url.as_deref(),
        HATENA_BASE_ENV,
        DEFAULT_HATENA_BASE,
    );
    let mut url = Url::parse(&format!("{base}/entry/jsonlite/")).map_err(|e| {
        typed_error(
            "invalid_request",
            format!("Invalid Hatena base URL: {e}"),
            "Check --base-url",
        )
    })?;
    url.query_pairs_mut().append_pair("url", target_url);

    let client = build_http_client(cfg.timeout, cfg.direct)?;
    let (final_url, body) = fetch_checked(
        &client,
        url.as_str(),
        "application/json",
        cfg.max_body_bytes,
    )
    .await?;

    let mut summary = parse_hatena_jsonlite(&body, target_url, limit, comments_only)?;
    ensure_non_empty(
        &summary.items,
        cfg.allow_empty,
        "Hatena Bookmark",
        "No matching bookmarks/comments found for URL; try without --comments-only or pass --allow-empty",
    )?;
    let freshness = freshest_timestamp(&summary.items);
    let mut collisions = sanitize_items(&mut summary.items, cfg.wrap_untrusted);
    let clean_entry_title = summary.entry_title.map(|t| {
        let (wrapped, c) = sanitize_and_wrap_untrusted(&t, &summary.entry_url, cfg.wrap_untrusted);
        collisions += c;
        wrapped
    });

    Ok(build_payload(
        "social.hatena",
        "hatena",
        "hatena_jsonlite",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({
            "target_url": target_url,
            "entry_title": clean_entry_title,
            "entry_url": summary.entry_url,
            "eid": summary.eid,
            "bookmark_count": summary.bookmark_count,
            "comment_count": summary.comment_count,
            "comments_only": comments_only,
        }),
        &summary.items,
    ))
}
