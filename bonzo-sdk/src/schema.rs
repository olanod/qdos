/// Metadata describing a skill's API surface.
/// Embedded in the `.bonzo_schema` ELF section by the `#[messages]` macro.
pub struct SkillSchema {
    pub name: &'static str,
    pub version: &'static str,
    pub messages: &'static [MessageSchema],
}

/// Describes a single message a skill can handle.
pub struct MessageSchema {
    pub name: &'static str,
    pub fields: &'static [FieldSchema],
    pub reply_type: &'static str,
}

/// Describes a single field in a message.
pub struct FieldSchema {
    pub name: &'static str,
    pub ty: &'static str,
}
