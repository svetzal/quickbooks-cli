use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    marker::PhantomData,
};

use super::{
    SearchItemsResult, ServiceError,
    fixture::{ACCOUNT, MetadataRead, Record, SERVICE},
};

type Attributes<'a> = HashMap<&'a str, &'a str>;

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

#[derive(Default)]
struct State {
    next_id: usize,
    records: Vec<Record>,
    locked_items: HashSet<String>,
    lock_new_items_outside_default: bool,
    default_collection_missing: bool,
    default_collection_locked: bool,
    failure: Option<(&'static str, ServiceError)>,
}

pub fn fail_next(operation: &'static str, error: ServiceError) {
    STATE.with_borrow_mut(|state| state.failure = Some((operation, error)));
}

fn check(operation: &str) -> Result<(), ServiceError> {
    STATE.with_borrow_mut(|state| {
        state
            .failure
            .take_if(|(name, _)| *name == operation)
            .map_or(Ok(()), |(_, error)| Err(error))
    })
}

// Drop the per-thread provider state even if a test fails after mutating it.
pub struct FakeProvider;

impl Drop for FakeProvider {
    fn drop(&mut self) {
        STATE.with_borrow_mut(|state| *state = State::default());
    }
}

impl FakeProvider {
    pub fn fail_metadata_read(&self, read: MetadataRead) {
        match read {
            MetadataRead::Attributes => fail_next("attributes", ServiceError::Locked),
            MetadataRead::Label => fail_next("label", ServiceError::Prompt),
        }
    }

    pub fn assert_metadata_cause(
        &self,
        read: MetadataRead,
        cause: &(dyn std::error::Error + 'static),
    ) {
        assert!(
            matches!(
                (read, cause.downcast_ref()),
                (MetadataRead::Attributes, Some(ServiceError::Locked))
                    | (MetadataRead::Label, Some(ServiceError::Prompt))
            ),
            "unexpected provider cause reading {read:?}: {cause}"
        );
    }

    pub fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        let label = format!("Synthetic {value} label");
        let mut attributes = HashMap::from([
            ("service", SERVICE),
            ("username", ACCOUNT),
            ("fixture", value),
        ]);
        attributes.extend(target.map(|target| ("target", target)));
        insert(collection, &label, attributes, value)
    }

    pub fn records(&self) -> Vec<Record> {
        STATE.with_borrow(|state| state.records.clone())
    }

    pub fn remove_default_collection(&self) {
        STATE.with_borrow_mut(|state| state.default_collection_missing = true);
    }

    pub fn lock_default_collection(&self) {
        STATE.with_borrow_mut(|state| state.default_collection_locked = true);
    }

    pub fn lock_item(&self, id: &str) {
        STATE.with_borrow_mut(|state| state.locked_items.insert(id.into()));
    }

    pub fn lock_other_collection(&self) {
        STATE.with_borrow_mut(|state| state.lock_new_items_outside_default = true);
    }
}

fn insert(
    collection: &'static str,
    label: &str,
    attributes: Attributes<'_>,
    value: &str,
) -> Record {
    STATE.with_borrow_mut(|state| {
        let record = Record {
            id: state.next_id.to_string(),
            collection,
            value: value.into(),
            label: label.into(),
            attributes: attributes
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        };
        state.next_id += 1;
        if state.lock_new_items_outside_default && collection == "other" {
            state.locked_items.insert(record.id.clone());
        }
        state.records.push(record.clone());
        record
    })
}

// The production crate omits DH when built without crypto features. The
// provider double still accepts the negotiation request and rejects DH.
pub enum EncryptionType {
    Plain,
    Dh,
}

pub struct Session;
pub struct Collection<'a>(PhantomData<&'a Session>);

pub struct Item<'a> {
    id: String,
    session: PhantomData<&'a Session>,
}

impl Session {
    pub fn connect(mode: EncryptionType) -> Result<Self, ServiceError> {
        check("connect")?;
        match mode {
            EncryptionType::Plain => Ok(Self),
            EncryptionType::Dh => Err(ServiceError::Unavailable),
        }
    }

    pub fn search_items(
        &self,
        attributes: Attributes<'_>,
    ) -> Result<SearchItemsResult<Item<'_>>, ServiceError> {
        check("service search")?;
        let (locked, unlocked) = search(None, attributes)
            .into_iter()
            .partition(|item| STATE.with_borrow(|state| state.locked_items.contains(&item.id)));
        Ok(SearchItemsResult { locked, unlocked })
    }

    pub fn get_default_collection(&self) -> Result<Collection<'_>, ServiceError> {
        STATE.with_borrow(|state| {
            if state.default_collection_missing {
                return Err(ServiceError::NoResult);
            }
            Ok(Collection(PhantomData))
        })
    }
}

impl Collection<'_> {
    pub fn search_items(&self, attributes: Attributes<'_>) -> Result<Vec<Item<'_>>, ServiceError> {
        check("collection search")?;
        Ok(search(Some("default"), attributes))
    }

    pub fn is_locked(&self) -> Result<bool, ServiceError> {
        Ok(STATE.with_borrow(|state| state.default_collection_locked))
    }

    pub fn unlock(&self) -> Result<(), ServiceError> {
        check("collection unlock")?;
        STATE.with_borrow_mut(|state| state.default_collection_locked = false);
        Ok(())
    }

    pub fn create_item(
        &self,
        label: &str,
        attributes: Attributes<'_>,
        value: &[u8],
        replace: bool,
        content_type: &str,
    ) -> Result<Item<'_>, ServiceError> {
        check("create")?;
        assert!(replace);
        assert_eq!(content_type, "text/plain");
        // A provider may prompt as part of CreateItem after an explicit
        // unlock prompt has been dismissed.
        if self.is_locked()? {
            self.unlock()?;
        }
        let record = insert(
            "default",
            label,
            attributes,
            std::str::from_utf8(value).unwrap(),
        );
        Ok(Item {
            id: record.id,
            session: PhantomData,
        })
    }
}

fn search(collection: Option<&str>, attributes: Attributes<'_>) -> Vec<Item<'static>> {
    STATE.with_borrow(|state| {
        state
            .records
            .iter()
            .filter(|record| {
                collection.is_none_or(|name| record.collection == name)
                    && attributes.iter().all(|(&name, value)| {
                        record
                            .attributes
                            .get(name)
                            .is_some_and(|stored| stored == value)
                    })
            })
            .map(|record| Item {
                id: record.id.clone(),
                session: PhantomData,
            })
            .collect()
    })
}

impl Item<'_> {
    pub fn get_attributes(&self) -> Result<HashMap<String, String>, ServiceError> {
        check("attributes")?;
        self.read_metadata(|record| record.attributes.clone())
    }

    pub fn get_label(&self) -> Result<String, ServiceError> {
        check("label")?;
        self.read_metadata(|record| record.label.clone())
    }

    fn read_metadata<T>(&self, read: impl FnOnce(&Record) -> T) -> Result<T, ServiceError> {
        STATE.with_borrow(|state| {
            state
                .records
                .iter()
                .find(|record| record.id == self.id)
                .map(read)
                .ok_or(ServiceError::NoResult)
        })
    }

    pub fn get_secret(&self) -> Result<Vec<u8>, ServiceError> {
        check("read")?;
        if STATE.with_borrow(|state| state.locked_items.contains(&self.id)) {
            return Err(ServiceError::Locked);
        }
        STATE.with_borrow(|state| {
            state
                .records
                .iter()
                .find(|record| record.id == self.id)
                .map(|record| record.value.as_bytes().to_vec())
                .ok_or(ServiceError::NoResult)
        })
    }

    pub fn set_secret(&self, value: &[u8], content_type: &str) -> Result<(), ServiceError> {
        check("update")?;
        assert_eq!(content_type, "text/plain");
        STATE.with_borrow_mut(|state| {
            let record = state
                .records
                .iter_mut()
                .find(|record| record.id == self.id)
                .ok_or(ServiceError::NoResult)?;
            record.value = std::str::from_utf8(value).unwrap().to_owned();
            Ok(())
        })
    }

    pub fn delete(&self) -> Result<(), ServiceError> {
        check("delete")?;
        STATE.with_borrow_mut(|state| {
            let position = state
                .records
                .iter()
                .position(|record| record.id == self.id)
                .ok_or(ServiceError::NoResult)?;
            state.records.remove(position);
            Ok(())
        })
    }

    pub fn unlock(&self) -> Result<(), ServiceError> {
        check("item unlock")?;
        STATE.with_borrow_mut(|state| state.locked_items.remove(&self.id));
        Ok(())
    }
}
