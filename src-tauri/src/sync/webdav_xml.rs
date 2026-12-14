use super::webdav::WebdavEtag;
use crate::domain::{CommandError, ErrorCode};
use quick_xml::{NsReader, events::Event, name::ResolveResult};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Multistatus,
    Response,
    Href,
    Status,
    Propstat,
    Prop,
    ResourceType,
    Collection,
    Etag,
    Other,
}

pub(crate) struct DavProperties {
    pub etag: Option<WebdavEtag>,
    pub is_collection: bool,
}

fn invalid_xml() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedFormat,
        "WebDAV 响应不是受支持的 DAV Multi-Status",
    )
}

pub(crate) fn parse_properties(
    body: &[u8],
    target: &reqwest::Url,
) -> Result<DavProperties, CommandError> {
    if body.len() > 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "WebDAV 属性响应超过 1 MiB",
        ));
    }
    let xml = std::str::from_utf8(body).map_err(|_| invalid_xml())?;
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut path_list = Vec::new();
    let mut root_seen = false;
    let mut declaration_seen = false;
    let mut response_count = 0;
    let mut event_count = 0;
    let mut href = String::new();
    let mut href_seen = false;
    let mut response_status = String::new();
    let mut response_status_seen = false;
    let mut prop_status = String::new();
    let mut prop_status_seen = false;
    let mut resource_type_seen = false;
    let mut is_collection = false;
    let mut etag_text = String::new();
    let mut etag_seen = false;
    let mut collection_result = None;
    let mut etag_result = None;
    loop {
        let (namespace, event) = reader.read_resolved_event().map_err(|_| invalid_xml())?;
        event_count += 1;
        if event_count > 8192 {
            return Err(invalid_xml());
        }
        let mut text = None;
        match event {
            Event::Start(element) => {
                if matches!(namespace, ResolveResult::Unknown(_)) {
                    return Err(invalid_xml());
                }
                let mut attribute_count = 0;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|_| invalid_xml())?;
                    attribute_count += 1;
                    if attribute_count > 64 || attribute.key.as_ref() == "xml:base" {
                        return Err(invalid_xml());
                    }
                }
                let is_dav =
                    matches!(namespace, ResolveResult::Bound(value) if value.as_ref() == "DAV:");
                let tag = if is_dav {
                    match element.local_name().as_ref() {
                        "multistatus" => Tag::Multistatus,
                        "response" => Tag::Response,
                        "href" => Tag::Href,
                        "status" => Tag::Status,
                        "propstat" => Tag::Propstat,
                        "prop" => Tag::Prop,
                        "resourcetype" => Tag::ResourceType,
                        "collection" => Tag::Collection,
                        "getetag" => Tag::Etag,
                        _ => Tag::Other,
                    }
                } else {
                    Tag::Other
                };
                if path_list.is_empty() {
                    if root_seen || tag != Tag::Multistatus {
                        return Err(invalid_xml());
                    }
                    root_seen = true;
                }
                path_list.push(tag);
                if path_list.len() > 32 {
                    return Err(invalid_xml());
                }
                match path_list.as_slice() {
                    [Tag::Multistatus, Tag::Response] => {
                        response_count += 1;
                        if response_count > 1 {
                            return Err(invalid_xml());
                        }
                    }
                    [Tag::Multistatus, Tag::Response, Tag::Href] => {
                        if href_seen {
                            return Err(invalid_xml());
                        }
                        href_seen = true;
                    }
                    [Tag::Multistatus, Tag::Response, Tag::Status] => {
                        if response_status_seen {
                            return Err(invalid_xml());
                        }
                        response_status_seen = true;
                    }
                    [Tag::Multistatus, Tag::Response, Tag::Propstat] => {
                        prop_status.clear();
                        prop_status_seen = false;
                        resource_type_seen = false;
                        is_collection = false;
                        etag_text.clear();
                        etag_seen = false;
                    }
                    [Tag::Multistatus, Tag::Response, Tag::Propstat, Tag::Status] => {
                        if prop_status_seen {
                            return Err(invalid_xml());
                        }
                        prop_status_seen = true;
                    }
                    [
                        Tag::Multistatus,
                        Tag::Response,
                        Tag::Propstat,
                        Tag::Prop,
                        Tag::ResourceType,
                    ] => {
                        if resource_type_seen {
                            return Err(invalid_xml());
                        }
                        resource_type_seen = true;
                    }
                    [
                        Tag::Multistatus,
                        Tag::Response,
                        Tag::Propstat,
                        Tag::Prop,
                        Tag::ResourceType,
                        Tag::Collection,
                    ] => {
                        is_collection = true;
                    }
                    [
                        Tag::Multistatus,
                        Tag::Response,
                        Tag::Propstat,
                        Tag::Prop,
                        Tag::Etag,
                    ] => {
                        if etag_seen {
                            return Err(invalid_xml());
                        }
                        etag_seen = true;
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                if path_list.as_slice() == [Tag::Multistatus, Tag::Response, Tag::Propstat] {
                    let status = parse_status(&prop_status)?;
                    if status == 200 {
                        if resource_type_seen {
                            if collection_result.is_some_and(|value| value != is_collection) {
                                return Err(invalid_xml());
                            }
                            collection_result = Some(is_collection);
                        }
                        if etag_seen && !etag_text.trim().is_empty() {
                            let etag = WebdavEtag::parse(etag_text.trim())?;
                            if etag_result.as_ref().is_some_and(|value| value != &etag) {
                                return Err(invalid_xml());
                            }
                            etag_result = Some(etag);
                        }
                    } else if (status == 401 || status == 403) && resource_type_seen {
                        return Err(CommandError::new(
                            ErrorCode::PermissionDenied,
                            "WebDAV 目录属性访问被拒绝",
                        ));
                    }
                }
                if path_list.pop().is_none() {
                    return Err(invalid_xml());
                }
            }
            Event::Text(value) => {
                text = Some(value.xml10_content().into_owned());
            }
            Event::CData(value) => {
                text = Some(value.xml10_content().into_owned());
            }
            Event::GeneralRef(value) => {
                text = Some(
                    if let Some(ch) = value.resolve_char_ref().map_err(|_| invalid_xml())? {
                        ch.to_string()
                    } else {
                        quick_xml::escape::resolve_predefined_entity(&value)
                            .ok_or_else(invalid_xml)?
                            .to_owned()
                    },
                );
            }
            Event::Decl(value) => {
                if root_seen
                    || declaration_seen
                    || value.version().map_err(|_| invalid_xml())?.as_ref() != "1.0"
                {
                    return Err(invalid_xml());
                }
                if let Some(encoding) = value.encoding() {
                    if !encoding
                        .map_err(|_| invalid_xml())?
                        .eq_ignore_ascii_case("utf-8")
                    {
                        return Err(invalid_xml());
                    }
                }
                declaration_seen = true;
            }
            Event::Comment(_) => {}
            Event::Eof => break,
            _ => return Err(invalid_xml()),
        }
        if let Some(text) = text {
            let destination = match path_list.as_slice() {
                [Tag::Multistatus, Tag::Response, Tag::Href] => Some(&mut href),
                [Tag::Multistatus, Tag::Response, Tag::Status] => Some(&mut response_status),
                [Tag::Multistatus, Tag::Response, Tag::Propstat, Tag::Status] => {
                    Some(&mut prop_status)
                }
                [
                    Tag::Multistatus,
                    Tag::Response,
                    Tag::Propstat,
                    Tag::Prop,
                    Tag::Etag,
                ] => Some(&mut etag_text),
                _ => None,
            };
            if let Some(destination) = destination {
                if destination.len().saturating_add(text.len()) > 4096 {
                    return Err(invalid_xml());
                }
                destination.push_str(&text);
            } else if path_list.is_empty() && !text.trim().is_empty() {
                return Err(invalid_xml());
            }
        }
    }
    if !path_list.is_empty() || !root_seen || response_count != 1 || !href_seen {
        return Err(invalid_xml());
    }
    let href_url = target.join(href.trim()).map_err(|_| invalid_xml())?;
    if &href_url != target {
        return Err(invalid_xml());
    }
    if response_status_seen && parse_status(&response_status)? != 200 {
        return Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "WebDAV 目标目录不可读取",
        ));
    }
    Ok(DavProperties {
        etag: etag_result,
        is_collection: collection_result.ok_or_else(invalid_xml)?,
    })
}

fn parse_status(value: &str) -> Result<u16, CommandError> {
    let mut part_list = value.split_ascii_whitespace();
    if !matches!(
        part_list.next(),
        Some("HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/2.0")
    ) {
        return Err(invalid_xml());
    }
    let code = part_list
        .next()
        .filter(|value| value.len() == 3)
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|code| (100..=599).contains(code))
        .ok_or_else(invalid_xml)?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn xml(href: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getetag>&quot;v1&quot;</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
        )
    }
    #[test]
    fn dav_namespace_directory_and_escaped_etag_are_required() {
        let url = reqwest::Url::parse("https://dav.example.com/dav/").unwrap();
        for document in [
            xml("/dav/"),
            xml("https://dav.example.com/dav/"),
            xml("/dav/")
                .replace("d:", "x:")
                .replace("xmlns:d", "xmlns:x"),
        ] {
            let properties = parse_properties(document.as_bytes(), &url).unwrap();
            assert!(properties.is_collection);
            assert_eq!(properties.etag.unwrap().as_str(), "\"v1\"");
        }
        assert!(
            !parse_properties(xml("/dav/").replace("<d:collection/>", "").as_bytes(), &url)
                .unwrap()
                .is_collection
        );
    }
    #[test]
    fn malformed_dtd_foreign_href_duplicate_response_and_failed_properties_are_rejected() {
        let url = reqwest::Url::parse("https://dav.example.com/dav/").unwrap();
        let base = xml("/dav/");
        let response = base
            .split("<d:response>")
            .nth(1)
            .unwrap()
            .split("</d:response>")
            .next()
            .unwrap();
        for document in [
            xml("https://other.example.com/dav/"),
            xml("/other/"),
            xml("/dav/?token=x"),
            base.replace("DAV:", "not-dav"),
            base.replace("</d:response>", "</d:propstat>"),
            base.replace(
                "<d:multistatus",
                "<!DOCTYPE root [<!ENTITY ext SYSTEM 'file:///secret'>]><d:multistatus",
            ),
            base.replace(
                "</d:multistatus>",
                &format!("<d:response>{response}</d:response></d:multistatus>"),
            ),
            base.replace("HTTP/1.1 200 OK", "HTTP/1.1 404 Not Found"),
            base.replace("encoding=\"utf-8\"", "encoding=\"utf-16\""),
            format!("{base}{base}"),
            base.replace(
                "<d:href>",
                "<d:href xml:base=\"https://other.example.com/\">",
            ),
        ] {
            assert!(parse_properties(document.as_bytes(), &url).is_err());
        }
        assert!(matches!(
            parse_properties(
                base.replace("HTTP/1.1 200 OK", "HTTP/1.1 403 Forbidden")
                    .as_bytes(),
                &url
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::PermissionDenied
        ));
    }
}
