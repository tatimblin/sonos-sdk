//! DIDL-Lite, the XML `Browse` returns in its `Result`
//!
//! Every ContentDirectory container answers in the same shape, so one parser
//! serves them all: the queue (`Q:0`) lists `<item>`s with a playable `<res>`,
//! Sonos favorites (`FV:2`) list `<item>`s whose metadata for playing them is in
//! `<r:resMD>`, and Sonos playlists (`SQ:`) list `<container>`s. A caller maps
//! each [`DidlObject`] to its own type.

use serde::Deserialize;

use crate::{ApiError, Result};

/// One `<item>` or `<container>` of a DIDL-Lite document, as the device sent
/// it. Elements that are absent or empty read as `None`.
///
/// `#[non_exhaustive]`: build one with [`DidlObject::new`] and set the fields
/// you need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DidlObject {
    /// The object's id (`@id`), e.g. `FV:2/1`, `Q:0/12` or `SQ:3`
    pub id: String,
    /// The id of the container it is listed in (`@parentID`)
    pub parent_id: String,
    /// Whether it is a `<container>` (a playlist, a folder) rather than an
    /// `<item>`
    pub is_container: bool,
    /// `dc:title`
    pub title: Option<String>,
    /// `dc:creator`, usually the artist
    pub creator: Option<String>,
    /// `r:albumArtist`, which Sonos sends for library tracks
    pub album_artist: Option<String>,
    /// `upnp:album`
    pub album: Option<String>,
    /// The first `upnp:albumArtURI`. Sonos often sends a path (`/getaa?...`)
    /// relative to the speaker's `http://<ip>:1400`.
    pub album_art_uri: Option<String>,
    /// `upnp:class`, e.g. `object.item.audioItem.musicTrack`
    pub class: Option<String>,
    /// The URI to play, the first `<res>`'s text
    pub uri: Option<String>,
    /// That `<res>`'s `@protocolInfo`
    pub protocol_info: Option<String>,
    /// That `<res>`'s `@duration`, `h:mm:ss`
    pub duration: Option<String>,
    /// `r:description`; for a favorite, the music service it comes from
    pub description: Option<String>,
    /// `r:type`; for a favorite, `instantPlay` or `shortcut`
    pub item_type: Option<String>,
    /// `r:resMD`: the DIDL-Lite metadata to play this object with, unescaped
    pub resource_metadata: Option<String>,
}

impl DidlObject {
    /// An `<item>` with this id and parent, every other field empty
    pub fn new(id: impl Into<String>, parent_id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            parent_id: parent_id.into(),
            ..Self::default()
        }
    }

    /// Parse a DIDL-Lite document into its objects, in document order.
    ///
    /// An empty string is an empty list. Elements this type does not model are
    /// skipped.
    pub fn parse_list(xml: &str) -> Result<Vec<DidlObject>> {
        if xml.trim().is_empty() {
            return Ok(vec![]);
        }
        let didl: DidlXml = quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse DIDL-Lite: {e}")))?;
        Ok(didl
            .objects
            .into_iter()
            .filter_map(|node| match node {
                NodeXml::Item(object) => Some(object.into_object(false)),
                NodeXml::Container(object) => Some(object.into_object(true)),
                NodeXml::Other => None,
            })
            .collect())
    }
}

/// `<DIDL-Lite>`. Its children are read in order as one list, so items and
/// containers may interleave.
#[derive(Deserialize)]
struct DidlXml {
    #[serde(rename = "$value", default)]
    objects: Vec<NodeXml>,
}

#[derive(Deserialize)]
enum NodeXml {
    #[serde(rename = "item")]
    Item(ObjectXml),
    #[serde(rename = "container")]
    Container(ObjectXml),
    #[serde(other)]
    Other,
}

/// An object's children are read in order as one list too: an element may
/// repeat (several `albumArtURI`s) and their order differs between
/// containers.
#[derive(Deserialize)]
struct ObjectXml {
    #[serde(rename = "@id", default)]
    id: String,
    #[serde(rename = "@parentID", default)]
    parent_id: String,
    #[serde(rename = "$value", default)]
    fields: Vec<FieldXml>,
}

/// Field names are element local names: quick-xml drops the `dc:`, `upnp:`
/// and `r:` prefixes.
#[derive(Deserialize)]
enum FieldXml {
    #[serde(rename = "title")]
    Title(Text),
    #[serde(rename = "creator")]
    Creator(Text),
    #[serde(rename = "albumArtist")]
    AlbumArtist(Text),
    #[serde(rename = "album")]
    Album(Text),
    #[serde(rename = "albumArtURI")]
    AlbumArtUri(Text),
    #[serde(rename = "class")]
    Class(Text),
    #[serde(rename = "res")]
    Res(ResXml),
    #[serde(rename = "description")]
    Description(Text),
    #[serde(rename = "type")]
    Type(Text),
    #[serde(rename = "resMD")]
    ResMd(Text),
    #[serde(other)]
    Other,
}

/// An element's text; an empty element reads as `""`.
#[derive(Deserialize)]
struct Text {
    #[serde(rename = "$text", default)]
    text: String,
}

#[derive(Deserialize)]
struct ResXml {
    #[serde(rename = "@protocolInfo", default)]
    protocol_info: String,
    #[serde(rename = "@duration", default)]
    duration: String,
    #[serde(rename = "$text", default)]
    uri: String,
}

impl ObjectXml {
    fn into_object(self, is_container: bool) -> DidlObject {
        let mut object = DidlObject {
            is_container,
            ..DidlObject::new(self.id, self.parent_id)
        };
        // The first of a repeated element wins.
        let set = |slot: &mut Option<String>, text: String| {
            if slot.is_none() {
                *slot = nonempty(text);
            }
        };
        for field in self.fields {
            match field {
                FieldXml::Title(t) => set(&mut object.title, t.text),
                FieldXml::Creator(t) => set(&mut object.creator, t.text),
                FieldXml::AlbumArtist(t) => set(&mut object.album_artist, t.text),
                FieldXml::Album(t) => set(&mut object.album, t.text),
                FieldXml::AlbumArtUri(t) => set(&mut object.album_art_uri, t.text),
                FieldXml::Class(t) => set(&mut object.class, t.text),
                FieldXml::Description(t) => set(&mut object.description, t.text),
                FieldXml::Type(t) => set(&mut object.item_type, t.text),
                FieldXml::ResMd(t) => set(&mut object.resource_metadata, t.text),
                FieldXml::Res(res) => {
                    if object.uri.is_none() && object.protocol_info.is_none() {
                        object.uri = nonempty(res.uri);
                        object.protocol_info = nonempty(res.protocol_info);
                        object.duration = nonempty(res.duration);
                    }
                }
                FieldXml::Other => {}
            }
        }
        object
    }
}

fn nonempty(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"<DIDL-Lite xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:r="urn:schemas-rinconnetworks-com:metadata-1-0/" xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/">"#;

    fn didl(body: &str) -> String {
        format!("{HEADER}{body}</DIDL-Lite>")
    }

    #[test]
    fn reads_a_favorite() {
        // Basement Playbar, Browse FV:2, 2026-12-09 (resMD shortened).
        let xml = didl(
            r#"<item id="FV:2/1" parentID="FV:2" restricted="false"><dc:title>Discover Sonos Radio</dc:title><upnp:class>object.itemobject.item.sonos-favorite</upnp:class><r:ordinal>0</r:ordinal><res></res><r:type>shortcut</r:type><r:description>Sonos Radio</r:description><r:resMD>&lt;DIDL-Lite&gt;&lt;item id=&quot;10fe2064&quot;&gt;&lt;dc:title&gt;Discover Sonos Radio&lt;/dc:title&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;</r:resMD></item>"#,
        );

        let objects = DidlObject::parse_list(&xml).unwrap();

        let mut expected = DidlObject::new("FV:2/1", "FV:2");
        expected.title = Some("Discover Sonos Radio".into());
        expected.class = Some("object.itemobject.item.sonos-favorite".into());
        expected.item_type = Some("shortcut".into());
        expected.description = Some("Sonos Radio".into());
        expected.resource_metadata = Some(
            r#"<DIDL-Lite><item id="10fe2064"><dc:title>Discover Sonos Radio</dc:title></item></DIDL-Lite>"#
                .into(),
        );
        assert_eq!(objects, vec![expected]);
    }

    #[test]
    fn reads_a_queue_track() {
        // Basement Playbar, Browse Q:0, 2026-12-09.
        let xml = didl(
            r#"<item id="Q:0/1" parentID="Q:0" restricted="true"><res protocolInfo="sonos.com-spotify:*:audio/x-spotify:*" duration="0:02:47">x-sonos-spotify:spotify%3atrack%3a4ixvjdNuDsqLezXhbaCee5?sid=12&amp;flags=8232&amp;sn=2</res><upnp:albumArtURI>/getaa?s=1&amp;u=x</upnp:albumArtURI><dc:title>Still in motion</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class><dc:creator>Les trois copines</dc:creator><upnp:album>Still in motion</upnp:album></item>"#,
        );

        let track = &DidlObject::parse_list(&xml).unwrap()[0];

        assert_eq!(
            track.uri.as_deref(),
            Some("x-sonos-spotify:spotify%3atrack%3a4ixvjdNuDsqLezXhbaCee5?sid=12&flags=8232&sn=2")
        );
        assert_eq!(
            track.protocol_info.as_deref(),
            Some("sonos.com-spotify:*:audio/x-spotify:*")
        );
        assert_eq!(track.duration.as_deref(), Some("0:02:47"));
        assert_eq!(track.album_art_uri.as_deref(), Some("/getaa?s=1&u=x"));
        assert_eq!(track.creator.as_deref(), Some("Les trois copines"));
        assert_eq!(track.album.as_deref(), Some("Still in motion"));
        assert!(!track.is_container);
    }

    #[test]
    fn reads_a_playlist_container_with_its_first_album_art() {
        // Basement Playbar, Browse SQ:, 2026-12-09 (four album arts, two kept).
        let xml = didl(
            r#"<container id="SQ:0" parentID="SQ:" restricted="true"><dc:title>ClaudeValidation</dc:title><res protocolInfo="file:*:audio/mpegurl:*">file:///jffs/settings/savedqueues.rsq#0</res><upnp:class>object.container.playlistContainer</upnp:class><upnp:albumArtURI>/getaa?first</upnp:albumArtURI><upnp:albumArtURI>/getaa?second</upnp:albumArtURI></container>"#,
        );

        let playlist = &DidlObject::parse_list(&xml).unwrap()[0];

        assert!(playlist.is_container);
        assert_eq!(playlist.id, "SQ:0");
        assert_eq!(playlist.title.as_deref(), Some("ClaudeValidation"));
        assert_eq!(playlist.album_art_uri.as_deref(), Some("/getaa?first"));
    }

    #[test]
    fn keeps_document_order_across_items_and_containers() {
        let xml = didl(
            r#"<item id="a" parentID="p"/><container id="b" parentID="p"/><desc id="x">ignored</desc><item id="c" parentID="p"/>"#,
        );

        let ids: Vec<_> = DidlObject::parse_list(&xml)
            .unwrap()
            .into_iter()
            .map(|o| (o.id, o.is_container))
            .collect();

        assert_eq!(
            ids,
            [("a".into(), false), ("b".into(), true), ("c".into(), false)]
        );
    }

    #[test]
    fn reads_the_album_artist() {
        let xml = didl(
            r#"<item id="Q:0/2" parentID="Q:0"><dc:title>Bags' Groove</dc:title><r:albumArtist>Miles Davis</r:albumArtist></item>"#,
        );

        let track = &DidlObject::parse_list(&xml).unwrap()[0];

        assert_eq!(track.album_artist.as_deref(), Some("Miles Davis"));
        assert_eq!(track.creator, None);
    }

    #[test]
    fn an_empty_result_is_an_empty_list() {
        assert_eq!(DidlObject::parse_list("").unwrap(), vec![]);
        assert_eq!(DidlObject::parse_list(&didl("")).unwrap(), vec![]);
    }

    #[test]
    fn malformed_xml_is_an_error() {
        assert!(DidlObject::parse_list("<DIDL-Lite><item").is_err());
    }
}
