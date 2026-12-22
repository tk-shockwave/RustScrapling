//! Bluesky's public AppView.

use super::*;

// ---------------------------------------------------------------------------
// 1. Bluesky (AT Protocol Public AppView API)
// ---------------------------------------------------------------------------

pub fn normalize_bluesky_actor(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(mut segs) = url.path_segments() {
            let mut non_empty = segs.by_ref().filter(|p| !p.is_empty());
            if non_empty.next() == Some("profile") {
                if let Some(actor) = non_empty.next() {
                    return actor.trim_start_matches('@').to_owned();
                }
            }
        }
    }
    trimmed.trim_start_matches('@').to_owned()
}

pub fn normalize_bluesky_post_uri(target: &str) -> Result<String, String> {
    let trimmed = target.trim();
    if trimmed.starts_with("at://") {
        return Ok(trimmed.to_owned());
    }
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(mut segs) = url.path_segments() {
            let mut non_empty = segs.by_ref().filter(|p| !p.is_empty());
            if non_empty.next() == Some("profile") {
                if let (Some(actor), Some("post"), Some(rkey)) =
                    (non_empty.next(), non_empty.next(), non_empty.next())
                {
                    let actor = actor.trim_start_matches('@');
                    return Ok(format!("at://{actor}/app.bsky.feed.post/{rkey}"));
                }
            }
        }
    }
    Err(typed_error(
        "invalid_request",
        format!("Could not parse Bluesky post target '{target}'"),
        "Pass an AT URI (at://did:.../app.bsky.feed.post/<rkey>) or https://bsky.app/profile/<handle>/post/<rkey>",
    ))
}

pub(super) fn bsky_uri_to_web_url(uri: &str, handle: Option<&str>) -> String {
    // at://<repo>/app.bsky.feed.post/<rkey>
    if let Some(rest) = uri.strip_prefix("at://") {
        let mut parts = rest.split('/');
        if let (Some(repo), Some("app.bsky.feed.post"), Some(rkey)) =
            (parts.next(), parts.next(), parts.next())
        {
            let actor = handle.filter(|h| !h.is_empty()).unwrap_or(repo);
            return format!("https://bsky.app/profile/{actor}/post/{rkey}");
        }
    }
    uri.to_owned()
}

// ---------------------------------------------------------------------------
// Zero-DOM Streaming Fast Path for Bluesky Public AppView JSON
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BskyAuthor<'a> {
    handle: Option<std::borrow::Cow<'a, str>>,
    display_name: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Default)]
struct BskyRecordBody<'a> {
    text: Option<std::borrow::Cow<'a, str>>,
    created_at: Option<std::borrow::Cow<'a, str>>,
    reply_parent_uri: Option<std::borrow::Cow<'a, str>>,
    facet_tags: Vec<std::borrow::Cow<'a, str>>,
    facet_uris: Vec<std::borrow::Cow<'a, str>>,
}

struct BskyEmbedImage<'a> {
    fullsize: Option<std::borrow::Cow<'a, str>>,
    thumb: Option<std::borrow::Cow<'a, str>>,
    alt: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Default)]
struct BskyEmbedExternal<'a> {
    uri: Option<std::borrow::Cow<'a, str>>,
    title: Option<std::borrow::Cow<'a, str>>,
    description: Option<std::borrow::Cow<'a, str>>,
    thumb: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Default)]
struct BskyEmbeddedRecord<'a> {
    uri: Option<std::borrow::Cow<'a, str>>,
    indexed_at: Option<std::borrow::Cow<'a, str>>,
    author: Option<BskyAuthor<'a>>,
    value: Option<BskyRecordBody<'a>>,
    record: Option<Box<BskyEmbeddedRecord<'a>>>,
    text: Option<std::borrow::Cow<'a, str>>,
    created_at: Option<std::borrow::Cow<'a, str>>,
    like_count: Option<u64>,
    repost_count: Option<u64>,
    reply_count: Option<u64>,
    quote_count: Option<u64>,
}

#[derive(Default)]
struct BskyEmbedView<'a> {
    images: Vec<BskyEmbedImage<'a>>,
    playlist: Option<std::borrow::Cow<'a, str>>,
    thumbnail: Option<std::borrow::Cow<'a, str>>,
    alt: Option<std::borrow::Cow<'a, str>>,
    external: Option<BskyEmbedExternal<'a>>,
    record: Option<Box<BskyEmbeddedRecord<'a>>>,
    media: Option<Box<BskyEmbedView<'a>>>,
}

#[derive(Default)]
struct BskyThreadNode<'a> {
    kind: Option<std::borrow::Cow<'a, str>>,
    parent: Option<Box<BskyThreadNode<'a>>>,
    post: Option<SocialItem>,
    replies: Vec<BskyThreadNode<'a>>,
}

fn scan_bsky_author<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<BskyAuthor<'a>, &'static str> {
    let mut out = BskyAuthor::default();
    sc.read_object(|k, sc| {
        match k {
            "handle" => out.handle = sc.next_opt_string()?,
            "displayName" => out.display_name = sc.next_opt_string()?,
            _ => sc.skip_value()?,
        }
        Ok(())
    })?;
    Ok(out)
}

fn scan_bsky_record_body<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<BskyRecordBody<'a>, &'static str> {
    let mut out = BskyRecordBody::default();
    sc.read_object(|k, sc| {
        match k {
            "text" => out.text = sc.next_opt_string()?,
            "createdAt" => out.created_at = sc.next_opt_string()?,
            "reply" => {
                if sc.peek() == Some(b'{') {
                    sc.read_object(|rk, sc| {
                        if rk == "parent" && sc.peek() == Some(b'{') {
                            sc.read_object(|pk, sc| {
                                if pk == "uri" {
                                    out.reply_parent_uri = sc.next_opt_string()?;
                                } else {
                                    sc.skip_value()?;
                                }
                                Ok(())
                            })?;
                        } else {
                            sc.skip_value()?;
                        }
                        Ok(())
                    })?;
                } else {
                    sc.skip_value()?;
                }
            }
            "facets" => {
                if sc.peek() == Some(b'[') {
                    sc.read_array(|sc| {
                        if sc.peek() == Some(b'{') {
                            sc.read_object(|fk, sc| {
                                if fk == "features" && sc.peek() == Some(b'[') {
                                    sc.read_array(|sc| {
                                        if sc.peek() == Some(b'{') {
                                            sc.read_object(|feat_k, sc| {
                                                match feat_k {
                                                    "tag" => {
                                                        if let Some(t) = sc.next_opt_string()? {
                                                            out.facet_tags.push(t);
                                                        }
                                                    }
                                                    "uri" => {
                                                        if let Some(u) = sc.next_opt_string()? {
                                                            out.facet_uris.push(u);
                                                        }
                                                    }
                                                    _ => sc.skip_value()?,
                                                }
                                                Ok(())
                                            })?;
                                        } else {
                                            sc.skip_value()?;
                                        }
                                        Ok(())
                                    })?;
                                } else {
                                    sc.skip_value()?;
                                }
                                Ok(())
                            })?;
                        } else {
                            sc.skip_value()?;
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
    Ok(out)
}

fn scan_bsky_embedded_record<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<BskyEmbeddedRecord<'a>, &'static str> {
    let mut out = BskyEmbeddedRecord::default();
    sc.read_object(|k, sc| {
        match k {
            "uri" => out.uri = sc.next_opt_string()?,
            "indexedAt" => out.indexed_at = sc.next_opt_string()?,
            "text" => out.text = sc.next_opt_string()?,
            "createdAt" => out.created_at = sc.next_opt_string()?,
            "author" => {
                if sc.peek() == Some(b'{') {
                    out.author = Some(scan_bsky_author(sc)?);
                } else {
                    sc.skip_value()?;
                }
            }
            "value" => {
                if sc.peek() == Some(b'{') {
                    out.value = Some(scan_bsky_record_body(sc)?);
                } else {
                    sc.skip_value()?;
                }
            }
            "record" => {
                if sc.peek() == Some(b'{') {
                    out.record = Some(Box::new(scan_bsky_embedded_record(sc)?));
                } else {
                    sc.skip_value()?;
                }
            }
            "likeCount" => out.like_count = sc.next_opt_u64()?,
            "repostCount" => out.repost_count = sc.next_opt_u64()?,
            "replyCount" => out.reply_count = sc.next_opt_u64()?,
            "quoteCount" => out.quote_count = sc.next_opt_u64()?,
            _ => sc.skip_value()?,
        }
        Ok(())
    })?;
    Ok(out)
}

fn scan_bsky_embed<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<BskyEmbedView<'a>, &'static str> {
    let mut out = BskyEmbedView::default();
    sc.read_object(|k, sc| {
        match k {
            "images" => {
                if sc.peek() == Some(b'[') {
                    sc.read_array(|sc| {
                        if sc.peek() == Some(b'{') {
                            let mut img = BskyEmbedImage {
                                fullsize: None,
                                thumb: None,
                                alt: None,
                            };
                            sc.read_object(|ik, sc| {
                                match ik {
                                    "fullsize" => img.fullsize = sc.next_opt_string()?,
                                    "thumb" => img.thumb = sc.next_opt_string()?,
                                    "alt" => img.alt = sc.next_opt_string()?,
                                    _ => sc.skip_value()?,
                                }
                                Ok(())
                            })?;
                            out.images.push(img);
                        } else {
                            sc.skip_value()?;
                        }
                        Ok(())
                    })?;
                } else {
                    sc.skip_value()?;
                }
            }
            "playlist" => out.playlist = sc.next_opt_string()?,
            "thumbnail" => out.thumbnail = sc.next_opt_string()?,
            "alt" => out.alt = sc.next_opt_string()?,
            "external" => {
                if sc.peek() == Some(b'{') {
                    let mut ext = BskyEmbedExternal::default();
                    sc.read_object(|ek, sc| {
                        match ek {
                            "uri" => ext.uri = sc.next_opt_string()?,
                            "title" => ext.title = sc.next_opt_string()?,
                            "description" => ext.description = sc.next_opt_string()?,
                            "thumb" => ext.thumb = sc.next_opt_string()?,
                            _ => sc.skip_value()?,
                        }
                        Ok(())
                    })?;
                    out.external = Some(ext);
                } else {
                    sc.skip_value()?;
                }
            }
            "record" => {
                if sc.peek() == Some(b'{') {
                    out.record = Some(Box::new(scan_bsky_embedded_record(sc)?));
                } else {
                    sc.skip_value()?;
                }
            }
            "media" => {
                if sc.peek() == Some(b'{') {
                    out.media = Some(Box::new(scan_bsky_embed(sc)?));
                } else {
                    sc.skip_value()?;
                }
            }
            _ => sc.skip_value()?,
        }
        Ok(())
    })?;
    Ok(out)
}

fn convert_bsky_embedded_record_typed(rec: BskyEmbeddedRecord<'_>) -> Option<SocialItem> {
    let target = if rec.value.is_none()
        && rec
            .record
            .as_deref()
            .is_some_and(|inner| inner.uri.is_some())
    {
        *rec.record?
    } else {
        rec
    };
    let target_uri = target.uri?;
    let (text, created_at) = if let Some(val) = target.value {
        (
            val.text
                .map(std::borrow::Cow::into_owned)
                .unwrap_or_default(),
            val.created_at
                .or(target.indexed_at)
                .map(std::borrow::Cow::into_owned),
        )
    } else {
        let inner = target.record?;
        (
            inner
                .text
                .map(std::borrow::Cow::into_owned)
                .unwrap_or_default(),
            inner
                .created_at
                .or(target.indexed_at)
                .map(std::borrow::Cow::into_owned),
        )
    };

    let handle = target
        .author
        .as_ref()
        .and_then(|a| a.handle.as_deref())
        .map(str::to_owned);
    let display_name = target
        .author
        .and_then(|a| a.display_name)
        .filter(|s| !s.is_empty())
        .map(std::borrow::Cow::into_owned);
    let url = bsky_uri_to_web_url(&target_uri, handle.as_deref());
    let mut metrics = BTreeMap::new();
    if let Some(v) = target.like_count {
        metrics.insert("likes".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = target.repost_count {
        metrics.insert("reposts".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = target.reply_count {
        metrics.insert("replies".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = target.quote_count {
        metrics.insert("quotes".to_owned(), Value::Number(v.into()));
    }
    Some(SocialItem {
        id: target_uri.into_owned(),
        platform: "bluesky".to_owned(),
        url,
        author: display_name.or_else(|| handle.clone()),
        author_handle: handle.map(|h| format!("@{h}")),
        text,
        created_at,
        metrics,
        ..Default::default()
    })
}

fn extract_bsky_embed_typed(
    embed: BskyEmbedView<'_>,
    links: &mut Vec<String>,
    media: &mut Vec<SocialMediaItem>,
    card: &mut Option<SocialCard>,
    quote: &mut Option<Box<SocialItem>>,
) {
    for img in embed.images {
        if let Some(u) = img.fullsize.or(img.thumb).filter(|s| !s.is_empty()) {
            let alt_text = img.alt.and_then(|a| {
                let t = a.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_owned())
                }
            });
            media.push(SocialMediaItem {
                url: u.into_owned(),
                kind: Some("image".to_owned()),
                alt_text,
            });
        }
    }
    if let Some(playlist) = embed.playlist.or(embed.thumbnail).filter(|s| !s.is_empty()) {
        let alt_text = embed.alt.and_then(|a| {
            let t = a.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        });
        media.push(SocialMediaItem {
            url: playlist.into_owned(),
            kind: Some("video".to_owned()),
            alt_text,
        });
    }
    if let Some(ext) = embed.external {
        let uri = ext
            .uri
            .filter(|s| !s.is_empty())
            .map(std::borrow::Cow::into_owned);
        if let Some(ref u) = uri {
            if !links.iter().any(|l| l == u) {
                links.push(u.clone());
            }
        }
        let title = ext.title.and_then(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        });
        let description = ext.description.and_then(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        });
        let image_url = ext
            .thumb
            .filter(|s| !s.is_empty())
            .map(std::borrow::Cow::into_owned);
        if card.is_none() && (title.is_some() || description.is_some() || uri.is_some()) {
            *card = Some(SocialCard {
                title,
                description,
                url: uri,
                image_url,
            });
        }
    }
    if quote.is_none() {
        if let Some(rec) = embed.record {
            if let Some(q) = convert_bsky_embedded_record_typed(*rec) {
                *quote = Some(Box::new(q));
            }
        }
    }
    if let Some(inner_media) = embed.media {
        extract_bsky_embed_typed(*inner_media, links, media, card, quote);
    }
}

fn scan_bsky_post_view<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<Option<SocialItem>, &'static str> {
    let mut uri: Option<std::borrow::Cow<'a, str>> = None;
    let mut indexed_at: Option<std::borrow::Cow<'a, str>> = None;
    let mut author: Option<BskyAuthor<'a>> = None;
    let mut record: Option<BskyRecordBody<'a>> = None;
    let mut embed: Option<BskyEmbedView<'a>> = None;
    let mut like_count: Option<u64> = None;
    let mut repost_count: Option<u64> = None;
    let mut reply_count: Option<u64> = None;
    let mut quote_count: Option<u64> = None;

    sc.read_object(|k, sc| {
        match k {
            "uri" => uri = sc.next_opt_string()?,
            "indexedAt" => indexed_at = sc.next_opt_string()?,
            "author" => {
                if sc.peek() == Some(b'{') {
                    author = Some(scan_bsky_author(sc)?);
                } else {
                    sc.skip_value()?;
                }
            }
            "record" => {
                if sc.peek() == Some(b'{') {
                    record = Some(scan_bsky_record_body(sc)?);
                } else {
                    sc.skip_value()?;
                }
            }
            "embed" => {
                if sc.peek() == Some(b'{') {
                    embed = Some(scan_bsky_embed(sc)?);
                } else {
                    sc.skip_value()?;
                }
            }
            "likeCount" => like_count = sc.next_opt_u64()?,
            "repostCount" => repost_count = sc.next_opt_u64()?,
            "replyCount" => reply_count = sc.next_opt_u64()?,
            "quoteCount" => quote_count = sc.next_opt_u64()?,
            _ => sc.skip_value()?,
        }
        Ok(())
    })?;

    let Some(record) = record else {
        return Ok(None);
    };
    let uri_str = uri.as_deref().unwrap_or("");
    let text = record
        .text
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_default();
    let created_at = record
        .created_at
        .or(indexed_at)
        .map(std::borrow::Cow::into_owned);
    let in_reply_to = record.reply_parent_uri.map(std::borrow::Cow::into_owned);
    let handle = author
        .as_ref()
        .and_then(|a| a.handle.as_deref())
        .map(str::to_owned);
    let display_name = author
        .and_then(|a| a.display_name)
        .filter(|s| !s.is_empty())
        .map(std::borrow::Cow::into_owned);
    let url = bsky_uri_to_web_url(uri_str, handle.as_deref());

    let mut metrics = BTreeMap::new();
    if let Some(v) = like_count {
        metrics.insert("likes".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = repost_count {
        metrics.insert("reposts".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = reply_count {
        metrics.insert("replies".to_owned(), Value::Number(v.into()));
    }
    if let Some(v) = quote_count {
        metrics.insert("quotes".to_owned(), Value::Number(v.into()));
    }

    let mut links = Vec::new();
    let mut media = Vec::new();
    let mut card = None;
    let mut quote = None;
    if let Some(emb) = embed {
        extract_bsky_embed_typed(emb, &mut links, &mut media, &mut card, &mut quote);
    }

    let mut tags = Vec::new();
    for tag in record.facet_tags {
        if !tags.iter().any(|t| t == tag.as_ref()) {
            tags.push(tag.into_owned());
        }
    }
    for uri_link in record.facet_uris {
        if !links.iter().any(|l| l == uri_link.as_ref()) {
            links.push(uri_link.into_owned());
        }
    }

    Ok(Some(SocialItem {
        id: uri_str.to_owned(),
        platform: "bluesky".to_owned(),
        url,
        author: display_name.or_else(|| handle.clone()),
        author_handle: handle.map(|h| format!("@{h}")),
        title: None,
        text,
        created_at,
        tags,
        metrics,
        links,
        media,
        card,
        quote,
        in_reply_to,
    }))
}

fn scan_bsky_thread_node<'a>(
    sc: &mut crate::common::JsonScanner<'a>,
) -> Result<BskyThreadNode<'a>, &'static str> {
    let mut node = BskyThreadNode::default();
    sc.read_object(|k, sc| {
        match k {
            "$type" => node.kind = sc.next_opt_string()?,
            "parent" => {
                if sc.peek() == Some(b'{') {
                    node.parent = Some(Box::new(scan_bsky_thread_node(sc)?));
                } else {
                    sc.skip_value()?;
                }
            }
            "post" => {
                if sc.peek() == Some(b'{') {
                    node.post = scan_bsky_post_view(sc)?;
                } else {
                    sc.skip_value()?;
                }
            }
            "replies" => {
                if sc.peek() == Some(b'[') {
                    sc.read_array(|sc| {
                        if sc.peek() == Some(b'{') {
                            node.replies.push(scan_bsky_thread_node(sc)?);
                        } else {
                            sc.skip_value()?;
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
    Ok(node)
}

fn flatten_bsky_thread_typed(
    node: BskyThreadNode<'_>,
    out: &mut Vec<SocialItem>,
    seen: &mut std::collections::HashSet<String>,
) {
    if let Some(parent) = node.parent {
        flatten_bsky_thread_typed(*parent, out, seen);
    }
    if let Some(item) = node.post {
        if item.id.is_empty() || seen.insert(item.id.clone()) {
            out.push(item);
        }
    }
    for reply in node.replies {
        flatten_bsky_thread_typed(reply, out, seen);
    }
}

pub fn parse_bluesky_feed_json(body: &str) -> Result<Vec<SocialItem>, String> {
    let mut sc = crate::common::JsonScanner::new(body);
    let mut items = Vec::new();
    sc.read_object(|k, sc| {
        if k == "feed" && sc.peek() == Some(b'[') {
            sc.read_array(|sc| {
                if sc.peek() == Some(b'{') {
                    sc.read_object(|ek, sc| {
                        if ek == "post" && sc.peek() == Some(b'{') {
                            if let Some(item) = scan_bsky_post_view(sc)? {
                                items.push(item);
                            }
                        } else {
                            sc.skip_value()?;
                        }
                        Ok(())
                    })?;
                } else {
                    sc.skip_value()?;
                }
                Ok(())
            })?;
        } else {
            sc.skip_value()?;
        }
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Bluesky JSON response: {e}"),
            "Verify the Bluesky AppView endpoint",
        )
    })?;
    Ok(items)
}

pub fn parse_bluesky_search_json(body: &str) -> Result<Vec<SocialItem>, String> {
    let mut sc = crate::common::JsonScanner::new(body);
    let mut items = Vec::new();
    sc.read_object(|k, sc| {
        if k == "posts" && sc.peek() == Some(b'[') {
            sc.read_array(|sc| {
                if sc.peek() == Some(b'{') {
                    if let Some(item) = scan_bsky_post_view(sc)? {
                        items.push(item);
                    }
                } else {
                    sc.skip_value()?;
                }
                Ok(())
            })?;
        } else {
            sc.skip_value()?;
        }
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Bluesky JSON response: {e}"),
            "Verify the Bluesky AppView endpoint",
        )
    })?;
    Ok(items)
}

pub fn parse_bluesky_thread_json(body: &str) -> Result<Vec<SocialItem>, String> {
    let mut sc = crate::common::JsonScanner::new(body);
    let mut thread: Option<BskyThreadNode<'_>> = None;
    sc.read_object(|k, sc| {
        if k == "thread" && sc.peek() == Some(b'{') {
            thread = Some(scan_bsky_thread_node(sc)?);
        } else {
            sc.skip_value()?;
        }
        Ok(())
    })
    .map_err(|e| {
        typed_error(
            "parse_error",
            format!("Invalid Bluesky JSON response: {e}"),
            "Verify the Bluesky AppView endpoint",
        )
    })?;
    let mut items = Vec::new();
    if let Some(thread) = thread {
        if let Some(kind) = thread.kind.as_deref() {
            if kind.ends_with("#notFoundPost") {
                return Err(typed_error(
                    SourceErrorKind::NotFound.as_str(),
                    "Bluesky post was not found (#notFoundPost)",
                    "Verify the post URL or AT-URI exists and is public",
                ));
            }
            if kind.ends_with("#blockedPost") {
                return Err(typed_error(
                    SourceErrorKind::Blocked.as_str(),
                    "Bluesky post is blocked (#blockedPost)",
                    "The target post or author is blocked from public access",
                ));
            }
        }
        let mut seen = std::collections::HashSet::new();
        flatten_bsky_thread_typed(thread, &mut items, &mut seen);
    }
    Ok(items)
}
#[allow(dead_code)]
fn parse_bluesky_embedded_record(rec: &Value) -> Option<SocialItem> {
    // Handle `app.bsky.embed.record#viewRecord` (nested inside `embed.record` or `embed.record.record`)
    let target = if rec.get("record").is_some_and(Value::is_object) && rec.get("value").is_none() {
        rec.get("record")?
    } else {
        rec
    };
    let uri = target.get("uri").and_then(Value::as_str)?;
    let value = target.get("value").or_else(|| target.get("record"))?;
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let created_at = value
        .get("createdAt")
        .and_then(Value::as_str)
        .or_else(|| target.get("indexedAt").and_then(Value::as_str))
        .map(str::to_owned);
    let author_obj = target.get("author");
    let handle = author_obj
        .and_then(|a| a.get("handle"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let display_name = author_obj
        .and_then(|a| a.get("displayName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let url = bsky_uri_to_web_url(uri, handle.as_deref());
    let mut metrics = BTreeMap::new();
    for (src, dst) in [
        ("likeCount", "likes"),
        ("repostCount", "reposts"),
        ("replyCount", "replies"),
        ("quoteCount", "quotes"),
    ] {
        if let Some(v) = target.get(src).and_then(Value::as_u64) {
            metrics.insert(dst.to_owned(), json!(v));
        }
    }
    Some(SocialItem {
        id: uri.to_owned(),
        platform: "bluesky".to_owned(),
        url,
        author: display_name.or_else(|| handle.clone()),
        author_handle: handle.map(|h| format!("@{h}")),
        text,
        created_at,
        metrics,
        ..Default::default()
    })
}

#[allow(dead_code)]
fn extract_bluesky_embed(
    embed: &Value,
    links: &mut Vec<String>,
    media: &mut Vec<SocialMediaItem>,
    card: &mut Option<SocialCard>,
    quote: &mut Option<Box<SocialItem>>,
) {
    // Images embed (`app.bsky.embed.images#view`)
    if let Some(images) = embed.get("images").and_then(Value::as_array) {
        for img in images {
            let url = img
                .get("fullsize")
                .or_else(|| img.get("thumb"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !url.is_empty() {
                let alt_text = img
                    .get("alt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                media.push(SocialMediaItem {
                    url: url.to_owned(),
                    kind: Some("image".to_owned()),
                    alt_text,
                });
            }
        }
    }

    // Video embed (`app.bsky.embed.video#view`)
    if let Some(playlist) = embed
        .get("playlist")
        .or_else(|| embed.get("thumbnail"))
        .and_then(Value::as_str)
    {
        if !playlist.is_empty() {
            media.push(SocialMediaItem {
                url: playlist.to_owned(),
                kind: Some("video".to_owned()),
                alt_text: embed
                    .get("alt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            });
        }
    }

    // External card (`app.bsky.embed.external#view`)
    if let Some(ext) = embed.get("external").and_then(Value::as_object) {
        let uri = ext
            .get("uri")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref u) = uri {
            if !links.iter().any(|l| l == u) {
                links.push(u.clone());
            }
        }
        let title = ext
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let description = ext
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let image_url = ext
            .get("thumb")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if card.is_none() && (title.is_some() || description.is_some() || uri.is_some()) {
            *card = Some(SocialCard {
                title,
                description,
                url: uri,
                image_url,
            });
        }
    }

    // Quoted record (`app.bsky.embed.record#view`)
    if quote.is_none() {
        if let Some(rec) = embed.get("record") {
            if let Some(q) = parse_bluesky_embedded_record(rec) {
                *quote = Some(Box::new(q));
            }
        }
    }

    // Combined `app.bsky.embed.recordWithMedia#view`
    if let Some(inner_media) = embed.get("media") {
        extract_bluesky_embed(inner_media, links, media, card, quote);
    }
}

#[allow(dead_code)]
pub fn parse_bluesky_post_view(post: &Value) -> Option<SocialItem> {
    let uri = post.get("uri").and_then(Value::as_str).unwrap_or("");
    let record = post.get("record")?;
    let text = record
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let created_at = record
        .get("createdAt")
        .and_then(Value::as_str)
        .or_else(|| post.get("indexedAt").and_then(Value::as_str))
        .map(str::to_owned);
    let in_reply_to = record
        .get("reply")
        .and_then(|r| r.get("parent"))
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let author_obj = post.get("author");
    let handle = author_obj
        .and_then(|a| a.get("handle"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let display_name = author_obj
        .and_then(|a| a.get("displayName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let url = bsky_uri_to_web_url(uri, handle.as_deref());

    let mut metrics = BTreeMap::new();
    for (src, dst) in [
        ("likeCount", "likes"),
        ("repostCount", "reposts"),
        ("replyCount", "replies"),
        ("quoteCount", "quotes"),
    ] {
        if let Some(v) = post.get(src).and_then(Value::as_u64) {
            metrics.insert(dst.to_owned(), Value::Number(v.into()));
        }
    }

    let mut links = Vec::new();
    let mut media = Vec::new();
    let mut card = None;
    let mut quote = None;
    if let Some(embed) = post.get("embed") {
        extract_bluesky_embed(embed, &mut links, &mut media, &mut card, &mut quote);
    }

    let mut tags = Vec::new();
    if let Some(facets) = record.get("facets").and_then(Value::as_array) {
        for facet in facets {
            if let Some(features) = facet.get("features").and_then(Value::as_array) {
                for feat in features {
                    if let Some(tag) = feat.get("tag").and_then(Value::as_str) {
                        if !tags.iter().any(|t| t == tag) {
                            tags.push(tag.to_owned());
                        }
                    }
                    if let Some(uri_link) = feat.get("uri").and_then(Value::as_str) {
                        if !links.iter().any(|l| l == uri_link) {
                            links.push(uri_link.to_owned());
                        }
                    }
                }
            }
        }
    }

    Some(SocialItem {
        id: uri.to_owned(),
        platform: "bluesky".to_owned(),
        url,
        author: display_name.or_else(|| handle.clone()),
        author_handle: handle.map(|h| format!("@{h}")),
        title: None,
        text,
        created_at,
        tags,
        metrics,
        links,
        media,
        card,
        quote,
        in_reply_to,
    })
}

#[allow(dead_code)]
fn flatten_bsky_thread(
    node: &Value,
    out: &mut Vec<SocialItem>,
    seen: &mut std::collections::HashSet<String>,
) {
    if let Some(parent) = node.get("parent") {
        flatten_bsky_thread(parent, out, seen);
    }
    if let Some(post) = node.get("post") {
        if let Some(item) = parse_bluesky_post_view(post) {
            if item.id.is_empty() || seen.insert(item.id.clone()) {
                out.push(item);
            }
        }
    }
    if let Some(replies) = node.get("replies").and_then(Value::as_array) {
        for reply in replies {
            flatten_bsky_thread(reply, out, seen);
        }
    }
}

pub(super) async fn run_bluesky(
    cfg: &SocialConfig,
    action: &BlueskyAction,
) -> Result<Value, String> {
    let started = Instant::now();
    let base = resolve_base_url(
        cfg.base_url.as_deref(),
        BLUESKY_BASE_ENV,
        DEFAULT_BLUESKY_BASE,
    );
    let client = build_http_client(cfg.timeout, cfg.direct)?;

    let (mut url, mode, mut meta_extra, profile_url) = match action {
        BlueskyAction::Search { query, limit, sort } => {
            let mut u =
                Url::parse(&format!("{base}/xrpc/app.bsky.feed.searchPosts")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid base URL: {e}"),
                        "Check --base-url",
                    )
                })?;
            u.query_pairs_mut()
                .append_pair("q", query)
                .append_pair("limit", &(*limit).clamp(1, 100).to_string())
                .append_pair("sort", sort);
            (u, "search", json!({ "query": query, "sort": sort }), None)
        }
        BlueskyAction::Profile { actor, limit } => {
            let clean_actor = normalize_bluesky_actor(actor);
            let mut u =
                Url::parse(&format!("{base}/xrpc/app.bsky.feed.getAuthorFeed")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid base URL: {e}"),
                        "Check --base-url",
                    )
                })?;
            u.query_pairs_mut()
                .append_pair("actor", &clean_actor)
                .append_pair("limit", &(*limit).clamp(1, 100).to_string());
            let mut pu =
                Url::parse(&format!("{base}/xrpc/app.bsky.actor.getProfile")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid base URL: {e}"),
                        "Check --base-url",
                    )
                })?;
            pu.query_pairs_mut().append_pair("actor", &clean_actor);
            (u, "profile", json!({ "actor": clean_actor }), Some(pu))
        }
        BlueskyAction::Thread { target, depth } => {
            let uri = normalize_bluesky_post_uri(target)?;
            let mut u =
                Url::parse(&format!("{base}/xrpc/app.bsky.feed.getPostThread")).map_err(|e| {
                    typed_error(
                        "invalid_request",
                        format!("Invalid base URL: {e}"),
                        "Check --base-url",
                    )
                })?;
            u.query_pairs_mut()
                .append_pair("uri", &uri)
                .append_pair("depth", &(*depth).clamp(1, 20).to_string());
            (u, "thread", json!({ "uri": uri, "depth": depth }), None)
        }
    };

    let _ = &mut url;
    let (main_res, profile_res) = if let Some(ref pu) = profile_url {
        let (m, p) = tokio::join!(
            fetch_checked(
                &client,
                url.as_str(),
                "application/json",
                cfg.max_body_bytes
            ),
            fetch_checked(&client, pu.as_str(), "application/json", cfg.max_body_bytes),
        );
        (m, Some(p))
    } else {
        (
            fetch_checked(
                &client,
                url.as_str(),
                "application/json",
                cfg.max_body_bytes,
            )
            .await,
            None,
        )
    };
    let (final_url, body) = main_res?;
    if let Some(Ok((_, prof_body))) = profile_res {
        if let Ok(prof_val) = serde_json::from_str::<Value>(&prof_body) {
            if let Some(obj) = meta_extra.as_object_mut() {
                obj.insert(
                    "profile".to_owned(),
                    json!({
                        "handle": prof_val.get("handle"),
                        "display_name": prof_val.get("displayName"),
                        "description": prof_val.get("description"),
                        "followers": prof_val.get("followersCount"),
                        "following": prof_val.get("followsCount"),
                        "posts": prof_val.get("postsCount"),
                    }),
                );
            }
        }
    }
    let mut items = match action {
        BlueskyAction::Search { .. } => parse_bluesky_search_json(&body)?,
        BlueskyAction::Profile { .. } => parse_bluesky_feed_json(&body)?,
        BlueskyAction::Thread { .. } => parse_bluesky_thread_json(&body)?,
    };

    ensure_non_empty(
        &items,
        cfg.allow_empty,
        "Bluesky",
        "Broaden the query/actor or pass --allow-empty to return exit 0 on empty results",
    )?;

    let freshness = freshest_timestamp(&items);
    let collisions = sanitize_items(&mut items, cfg.wrap_untrusted);
    Ok(build_payload(
        "social.bluesky",
        "bluesky",
        "bluesky_appview",
        &final_url,
        started.elapsed().as_millis() as u64,
        freshness,
        cfg.wrap_untrusted,
        collisions,
        json!({ "mode": mode, "details": meta_extra }),
        &items,
    ))
}
