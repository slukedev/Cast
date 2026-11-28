//! The protobuf `CastMessage`, declared with prost derives so no build script or `protoc` is needed.

/// Protocol version carried in every message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum ProtocolVersion {
    /// `CASTV2_1_0`, the only version in use.
    Castv210 = 0,
}

/// Whether the payload is UTF-8 text (JSON) or binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PayloadType {
    /// `payload_utf8` is set.
    String = 0,
    /// `payload_binary` is set.
    Binary = 1,
}

/// One message on a Cast channel.
#[derive(Clone, PartialEq, prost::Message)]
pub struct CastMessage {
    /// Always [`ProtocolVersion::Castv210`].
    #[prost(enumeration = "ProtocolVersion", required, tag = "1")]
    pub protocol_version: i32,
    /// Sender endpoint id, for example `sender-0`.
    #[prost(string, required, tag = "2")]
    pub source_id: String,
    /// Receiver endpoint id, for example `receiver-0` or a transport id.
    #[prost(string, required, tag = "3")]
    pub destination_id: String,
    /// Namespace such as `urn:x-cast:com.google.cast.tp.heartbeat`.
    #[prost(string, required, tag = "4")]
    pub namespace: String,
    /// Selects which payload field is meaningful.
    #[prost(enumeration = "PayloadType", required, tag = "5")]
    pub payload_type: i32,
    /// JSON payload for `PayloadType::String`.
    #[prost(string, optional, tag = "6")]
    pub payload_utf8: Option<String>,
    /// Raw payload for `PayloadType::Binary`.
    #[prost(bytes = "vec", optional, tag = "7")]
    pub payload_binary: Option<Vec<u8>>,
}

impl CastMessage {
    /// Builds a JSON string message.
    pub fn json(
        source: impl Into<String>,
        destination: impl Into<String>,
        namespace: impl Into<String>,
        payload: impl Into<String>,
    ) -> Self {
        Self {
            protocol_version: ProtocolVersion::Castv210 as i32,
            source_id: source.into(),
            destination_id: destination.into(),
            namespace: namespace.into(),
            payload_type: PayloadType::String as i32,
            payload_utf8: Some(payload.into()),
            payload_binary: None,
        }
    }

    /// The JSON payload, if this is a string message.
    pub fn text(&self) -> Option<&str> {
        self.payload_utf8.as_deref()
    }
}
