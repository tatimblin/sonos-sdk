//! ContentDirectory service operations

use serde::Serialize;

use super::didl::DidlObject;
use crate::operation::{define_operation_with_response, ValidationError};
use crate::Validate;

// =============================================================================
// BROWSE
// =============================================================================

/// What `Browse` returns about `ObjectID`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BrowseFlag {
    /// The objects inside it (`BrowseDirectChildren`), paged
    DirectChildren,
    /// The object itself (`BrowseMetadata`)
    Metadata,
}

impl std::fmt::Display for BrowseFlag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            BrowseFlag::DirectChildren => "BrowseDirectChildren",
            BrowseFlag::Metadata => "BrowseMetadata",
        })
    }
}

define_operation_with_response! {
    operation: BrowseOperation,
    action: "Browse",
    service: ContentDirectory,
    request: {
        object_id: String,
        browse_flag: BrowseFlag,
        filter: String,
        starting_index: u32,
        requested_count: u32,
        sort_criteria: String,
    },
    response: BrowseResponse {
        result: String,
        number_returned: u32,
        total_matches: u32,
        update_id: u32,
    },
    request_xml_mapping: {
        object_id: "ObjectID",
        browse_flag: "BrowseFlag",
        filter: "Filter",
        starting_index: "StartingIndex",
        requested_count: "RequestedCount",
        sort_criteria: "SortCriteria",
    },
    xml_mapping: {
        result: "Result",
        number_returned: "NumberReturned",
        total_matches: "TotalMatches",
        update_id: "UpdateID",
    },
}

impl Validate for BrowseOperationRequest {
    fn validate_basic(&self) -> Result<(), ValidationError> {
        if self.object_id.is_empty() {
            return Err(ValidationError::Custom {
                parameter: "object_id".to_string(),
                message: "names no container".to_string(),
            });
        }
        Ok(())
    }
}

pub use browse_operation as browse;

/// How many objects [`browse_children`] asks for at once. Sonos answers at
/// most 100 per `Browse`.
pub const PAGE_SIZE: u32 = 100;

/// Every object in a container, from [`browse_children`]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BrowsedChildren {
    /// The container's objects, in the device's order
    pub objects: Vec<DidlObject>,
    /// The container's own version (`UpdateID`). It moves whenever the
    /// container changes, and is the number its `ContainerUpdateIDs` entry
    /// carries (`Q:0,48`). It is not the household-wide `FavoritesUpdateID` or
    /// `SavedQueuesUpdateID`.
    pub update_id: u32,
}

/// Read every object in the container `object_id` (`Q:0`, `FV:2`, `SQ:`...)
///
/// `Browse` with `BrowseDirectChildren`, `Filter` `*` and no sort, asking for
/// [`PAGE_SIZE`] objects at a time until it has `TotalMatches`. If the
/// container changes between two pages (its `UpdateID` moves), it starts over,
/// up to three times.
pub fn browse_children(
    client: &crate::SonosClient,
    ip: &str,
    object_id: &str,
) -> crate::Result<BrowsedChildren> {
    read_pages(|start| {
        let page = browse(
            object_id.to_string(),
            BrowseFlag::DirectChildren,
            "*".to_string(),
            start,
            PAGE_SIZE,
            String::new(),
        )
        .build()?;
        client.execute_enhanced(ip, page)
    })
}

/// How many times [`read_pages`] reads a container that keeps changing.
const ATTEMPTS: usize = 3;

/// Page through a container with `page(starting_index)`.
fn read_pages(
    mut page: impl FnMut(u32) -> crate::Result<BrowseResponse>,
) -> crate::Result<BrowsedChildren> {
    let mut attempt = 1;
    'attempt: loop {
        let mut children = BrowsedChildren::default();
        let mut read: u32 = 0;
        loop {
            let response = page(read)?;
            if read == 0 {
                children.update_id = response.update_id;
            } else if response.update_id != children.update_id && attempt < ATTEMPTS {
                attempt += 1;
                continue 'attempt;
            }
            children
                .objects
                .extend(DidlObject::parse_list(&response.result)?);
            read = read.saturating_add(response.number_returned);
            if response.number_returned == 0 || read >= response.total_matches {
                return Ok(children);
            }
        }
    }
}

// =============================================================================
// GET SYSTEM UPDATE ID
// =============================================================================

define_operation_with_response! {
    operation: GetSystemUpdateIDOperation,
    action: "GetSystemUpdateID",
    service: ContentDirectory,
    request: {},
    response: GetSystemUpdateIDResponse {
        id: u32,
    },
    xml_mapping: {
        id: "Id",
    },
}

impl Validate for GetSystemUpdateIDOperationRequest {}

pub use get_system_update_i_d_operation as get_system_update_id;

// =============================================================================
// SERVICE CONSTANT AND SUBSCRIPTION HELPERS
// =============================================================================

/// Service constant for ContentDirectory
pub const SERVICE: crate::Service = crate::Service::ContentDirectory;

/// Subscribe to ContentDirectory events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to ContentDirectory events with custom timeout
pub fn subscribe_with_timeout(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
    timeout_seconds: u32,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe_with_timeout(ip, SERVICE, callback_url, timeout_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::UPnPOperation;

    #[test]
    fn browse_writes_every_argument_in_order() {
        let op = browse(
            "FV:2".to_string(),
            BrowseFlag::DirectChildren,
            "*".to_string(),
            100,
            50,
            String::new(),
        )
        .build()
        .unwrap();

        assert_eq!(op.action(), "Browse");
        assert_eq!(
            BrowseOperation::build_payload(op.request()).unwrap(),
            "<InstanceID>0</InstanceID><ObjectID>FV:2</ObjectID>\
             <BrowseFlag>BrowseDirectChildren</BrowseFlag><Filter>*</Filter>\
             <StartingIndex>100</StartingIndex><RequestedCount>50</RequestedCount>\
             <SortCriteria></SortCriteria>"
        );
    }

    #[test]
    fn browse_needs_a_container() {
        let request = BrowseOperationRequest {
            object_id: String::new(),
            browse_flag: BrowseFlag::Metadata,
            filter: "*".to_string(),
            starting_index: 0,
            requested_count: 1,
            sort_criteria: String::new(),
            instance_id: 0,
        };
        assert!(BrowseOperation::build_payload(&request).is_err());
    }

    #[test]
    fn browse_reads_the_result_and_its_counts() {
        // Basement Playbar, Browse FV:2 with RequestedCount 1, 2026-12-09
        // (Result shortened).
        let xml = r#"<u:BrowseResponse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1"><Result>&lt;DIDL-Lite&gt;&lt;item id=&quot;FV:2/1&quot; parentID=&quot;FV:2&quot;&gt;&lt;dc:title&gt;Discover Sonos Radio&lt;/dc:title&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;</Result><NumberReturned>1</NumberReturned><TotalMatches>3</TotalMatches><UpdateID>4</UpdateID></u:BrowseResponse>"#;

        let response = BrowseOperation::parse_response(xml).unwrap();

        assert_eq!(
            response.result,
            r#"<DIDL-Lite><item id="FV:2/1" parentID="FV:2"><dc:title>Discover Sonos Radio</dc:title></item></DIDL-Lite>"#
        );
        assert_eq!(response.number_returned, 1);
        assert_eq!(response.total_matches, 3);
        assert_eq!(response.update_id, 4);
    }

    #[test]
    fn get_system_update_id_reads_the_id() {
        let xml = r#"<u:GetSystemUpdateIDResponse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1"><Id>37</Id></u:GetSystemUpdateIDResponse>"#;

        assert_eq!(
            GetSystemUpdateIDOperation::parse_response(xml).unwrap().id,
            37
        );
    }

    /// A page of `ids` out of `total`, at container version `update_id`.
    fn page(ids: &[&str], total: u32, update_id: u32) -> BrowseResponse {
        let items: String = ids
            .iter()
            .map(|id| format!(r#"<item id="{id}" parentID="Q:0"/>"#))
            .collect();
        BrowseResponse {
            result: format!("<DIDL-Lite>{items}</DIDL-Lite>"),
            number_returned: ids.len() as u32,
            total_matches: total,
            update_id,
        }
    }

    fn ids(children: &BrowsedChildren) -> Vec<&str> {
        children.objects.iter().map(|o| o.id.as_str()).collect()
    }

    #[test]
    fn read_pages_asks_from_where_the_last_page_ended() {
        let mut asked = vec![];
        let children = read_pages(|start| {
            asked.push(start);
            Ok(match start {
                0 => page(&["a", "b"], 3, 7),
                2 => page(&["c"], 3, 7),
                _ => unreachable!("asked from {start}"),
            })
        })
        .unwrap();

        assert_eq!(asked, [0, 2]);
        assert_eq!(ids(&children), ["a", "b", "c"]);
        assert_eq!(children.update_id, 7);
    }

    #[test]
    fn read_pages_stops_when_a_page_is_empty() {
        // TotalMatches says more, but the device has nothing left to give.
        let mut calls = 0;
        let children = read_pages(|start| {
            calls += 1;
            Ok(match start {
                0 => page(&["a"], 5, 1),
                _ => page(&[], 5, 1),
            })
        })
        .unwrap();

        assert_eq!(calls, 2);
        assert_eq!(ids(&children), ["a"]);
    }

    #[test]
    fn read_pages_starts_over_when_the_container_changes() {
        let mut versions = [1, 2, 2, 2].into_iter();
        let children = read_pages(|start| {
            let version = versions.next().unwrap();
            Ok(match start {
                0 => page(&["a"], 2, version),
                _ => page(&["b"], 2, version),
            })
        })
        .unwrap();

        // Version 1's first page was dropped; version 2 read in full.
        assert_eq!(ids(&children), ["a", "b"]);
        assert_eq!(children.update_id, 2);
        assert_eq!(versions.next(), None);
    }

    #[test]
    fn read_pages_gives_up_starting_over_after_three_attempts() {
        let mut version = 0;
        let mut calls = 0;
        let children = read_pages(|start| {
            calls += 1;
            version += 1;
            Ok(match start {
                0 => page(&["a"], 2, version),
                _ => page(&["b"], 2, version),
            })
        })
        .unwrap();

        // Two restarts, then the third attempt keeps what it read.
        assert_eq!(calls, 6);
        assert_eq!(ids(&children), ["a", "b"]);
    }

    #[test]
    fn read_pages_passes_on_a_failed_page() {
        let result = read_pages(|_| Err(crate::ApiError::ParseError("boom".into())));
        assert!(result.is_err());
    }
}
