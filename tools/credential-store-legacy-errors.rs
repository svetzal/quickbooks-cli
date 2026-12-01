use keyring::{Error, secret_service::SsCredential};

pub fn candidates(error: &anyhow::Error) -> Vec<super::contract::Candidate> {
    let Some(Error::Ambiguous(candidates)) = error.downcast_ref() else {
        panic!("expected candidate metadata, got {error}");
    };
    candidates
        .iter()
        .map(|candidate| {
            let candidate = candidate.as_any().downcast_ref::<SsCredential>().unwrap();
            (candidate.label.clone(), candidate.attributes.clone())
        })
        .collect()
}
