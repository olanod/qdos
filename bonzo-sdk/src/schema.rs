/// Metadata describing a skill's API surface.
/// Embedded in the `.bonzo_schema` ELF section by the `#[messages]` macro.
#[repr(C)]
pub struct SkillSchema {
    pub name: &'static str,
    pub version: &'static str,
    pub messages: &'static [MessageSchema],
}

/// Describes a single message a skill can handle.
#[repr(C)]
pub struct MessageSchema {
    pub name: &'static str,
    pub fields: &'static [FieldSchema],
    pub reply_type: &'static str,
}

/// Describes a single field in a message.
#[repr(C)]
pub struct FieldSchema {
    pub name: &'static str,
    pub ty: &'static str,
}
