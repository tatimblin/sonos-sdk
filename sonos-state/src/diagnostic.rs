//! Every variable a NOTIFY carries, as raw text, for diagnostics.
//!
//! The typed decoders read only the variables the SDK models. This reads all of
//! them, whatever the service, so a consumer can see what a speaker sends that
//! the SDK does not type yet. It parses the body generically and touches no
//! per-service parser: a new service's NOTIFYs are covered as soon as they reach
//! sonos-state.
//!
//! Two shapes are read:
//!
//! - each `<e:property>` child, whose value is its text
//!   (`<GroupVolume>29</GroupVolume>`);
//! - `LastChange`, whose escaped `<Event>` holds one element per instance
//!   (`<InstanceID val="0">`, or `<QueueID>` in Queue) and, inside it, one
//!   element per variable with its value in `val` and, for RenderingControl
//!   levels, a `channel` (`<Volume channel="LF" val="100"/>`). `LastChange`
//!   itself is not reported, only what it holds.
//!
//! Names are local: `r:SleepTimerGeneration` reads as `SleepTimerGeneration`.

use std::fmt;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use sonos_api::Service;

/// One evented variable as the speaker sent it.
///
/// Delivered as [`PropertyChange::Diagnostic`](crate::PropertyChange::Diagnostic)
/// to a speaker that diagnostics are watched on, only when its value differs
/// from the last one seen. Values are passed whole, however long: the
/// `ZoneGroupState` XML and DIDL-Lite metadata run to kilobytes, and shortening
/// them is the consumer's call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RawVariable {
    /// The service whose NOTIFY carried it
    pub service: Service,
    /// The variable's name, without a namespace prefix
    pub variable: String,
    /// The `channel` attribute, for RenderingControl levels such as
    /// `Volume` (`Master`, `LF`, `RF`)
    pub channel: Option<String>,
    /// The value, unescaped
    pub value: String,
}

impl RawVariable {
    /// The watch key that turns diagnostics on for a speaker.
    pub const KEY: &'static str = "diagnostic";

    /// A variable without a channel; add one with
    /// [`with_channel`](Self::with_channel). `#[non_exhaustive]` rules out a
    /// struct literal outside this crate, so a consumer's tests build one here.
    ///
    /// ```
    /// # use sonos_api::Service;
    /// # use sonos_state::RawVariable;
    /// let raw = RawVariable::new(Service::RenderingControl, "Volume", "100").with_channel("LF");
    /// assert_eq!(raw.to_string(), "RenderingControl.Volume[LF] 100");
    /// ```
    pub fn new(service: Service, variable: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            service,
            variable: variable.into(),
            channel: None,
            value: value.into(),
        }
    }

    /// Set [`channel`](Self::channel).
    pub fn with_channel(mut self, channel: impl Into<String>) -> Self {
        self.channel = Some(channel.into());
        self
    }
}

/// `AVTransport.CurrentPlayMode REPEAT_ALL`, or with a channel
/// `RenderingControl.Volume[LF] 100`.
impl fmt::Display for RawVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.service.name(), self.variable)?;
        if let Some(channel) = &self.channel {
            write!(f, "[{channel}]")?;
        }
        write!(f, " {}", self.value)
    }
}

/// Every variable in a NOTIFY `body` from `service`, in document order.
///
/// A body that stops parsing part way yields what was read before the fault.
pub(crate) fn raw_variables(service: Service, body: &str) -> Vec<RawVariable> {
    let mut out = Vec::new();
    if let Err(error) = read_properties(service, body, &mut out) {
        tracing::debug!(?service, %error, "NOTIFY body only partly read for diagnostics");
    }
    out
}

type Result<T> = std::result::Result<T, quick_xml::Error>;

/// Read the `<e:propertyset>`'s `<e:property>` children into `out`.
fn read_properties(service: Service, body: &str, out: &mut Vec<RawVariable>) -> Result<()> {
    let mut reader = Reader::from_str(body);
    let mut depth = 0;
    loop {
        match reader.read_event()? {
            Event::Start(e) if depth == 2 => {
                // propertyset > property > this variable
                let variable = local_name(&e);
                let value = reader.read_text(e.name())?;
                let value = quick_xml::escape::unescape(&value)?;
                if variable == "LastChange" {
                    read_last_change(service, &value, out)?;
                } else {
                    out.push(RawVariable::new(service, variable, value));
                }
            }
            Event::Empty(e) if depth == 2 => {
                out.push(RawVariable::new(service, local_name(&e), ""));
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// Read a `LastChange` document: `<Event>`, one element per instance, one
/// element per variable inside it.
fn read_last_change(service: Service, xml: &str, out: &mut Vec<RawVariable>) -> Result<()> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0;
    loop {
        match reader.read_event()? {
            Event::Empty(e) if depth == 2 => out.push(variable(service, &e)?),
            Event::Start(e) if depth == 2 => {
                out.push(variable(service, &e)?);
                reader.read_to_end(e.name())?;
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// A `LastChange` variable element: `<Volume channel="LF" val="100"/>`.
fn variable(service: Service, e: &BytesStart<'_>) -> Result<RawVariable> {
    let mut value = String::new();
    let mut channel = None;
    for attr in e.attributes() {
        let attr = attr?;
        match attr.key.local_name().as_ref() {
            b"val" => value = attr.unescape_value()?.into_owned(),
            b"channel" => channel = Some(attr.unescape_value()?.into_owned()),
            _ => {}
        }
    }
    Ok(RawVariable {
        channel,
        ..RawVariable::new(service, local_name(e), value)
    })
}

fn local_name(e: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(service: Service, body: &str) -> Vec<String> {
        raw_variables(service, body)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn reads_top_level_properties() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><GroupVolume>29</GroupVolume></e:property><e:property><GroupMute>0</GroupMute></e:property><e:property><VirtualLineInGroupID></VirtualLineInGroupID></e:property></e:propertyset>"#;
        assert_eq!(
            lines(Service::GroupRenderingControl, body),
            [
                "GroupRenderingControl.GroupVolume 29",
                "GroupRenderingControl.GroupMute 0",
                "GroupRenderingControl.VirtualLineInGroupID ",
            ]
        );
    }

    #[test]
    fn reads_last_change_with_channels_and_prefixes() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/RCS/&quot; xmlns:r=&quot;urn:schemas-rinconnetworks-com:metadata-1-0/&quot;&gt;&lt;InstanceID val=&quot;0&quot;&gt;&lt;Volume channel=&quot;LF&quot; val=&quot;100&quot;/&gt;&lt;OutputFixed val=&quot;0&quot;/&gt;&lt;r:SleepTimerGeneration val=&quot;3&quot;/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;
        assert_eq!(
            lines(Service::RenderingControl, body),
            [
                "RenderingControl.Volume[LF] 100",
                "RenderingControl.OutputFixed 0",
                "RenderingControl.SleepTimerGeneration 3",
            ]
        );
    }

    /// Metadata is escaped twice, once for `LastChange` and once for `val`, and
    /// keeps its own escaping (`&amp;`) once both are undone.
    #[test]
    fn unescapes_values_nested_in_last_change() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event&gt;&lt;InstanceID val=&quot;0&quot;&gt;&lt;CurrentTrackMetaData val=&quot;&amp;lt;DIDL-Lite&amp;gt;&amp;amp;amp;&amp;lt;/DIDL-Lite&amp;gt;&quot;/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;
        let vars = raw_variables(Service::AVTransport, body);
        assert_eq!(vars[0].variable, "CurrentTrackMetaData");
        assert_eq!(vars[0].value, "<DIDL-Lite>&amp;</DIDL-Lite>");
    }

    #[test]
    fn a_broken_body_yields_what_came_before_the_fault() {
        let body = r#"<e:propertyset><e:property><GroupMute>1</GroupMute></e:property><e:property><GroupVolume>2</Oops></e:property></e:propertyset>"#;
        assert_eq!(
            lines(Service::GroupRenderingControl, body),
            ["GroupRenderingControl.GroupMute 1"]
        );
    }
}
