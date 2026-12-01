use std::collections::HashMap;

pub const SERVICE: &str = "mojility-qbo-cli";
pub const ACCOUNT: &str = "realm-id";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub id: String,
    pub collection: &'static str,
    pub value: String,
    pub label: String,
    pub attributes: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug)]
pub enum MetadataRead {
    Attributes,
    Label,
}
