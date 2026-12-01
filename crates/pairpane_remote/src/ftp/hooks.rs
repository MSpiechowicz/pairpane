//! What the tests of this crate (and of the app, with the `test-server` feature) may change in how a site is made: the
//! certificates they trust in place of the system's, and the features of a server they pretend it does not have. Without
//! the feature the pool has neither, and the system's certificate store alone decides who is trusted.

use std::sync::Arc;

use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls_platform_verifier::Verifier;

use super::Limits;

#[cfg(any(test, feature = "test-server"))]
use std::sync::{Mutex, MutexGuard};

#[cfg(any(test, feature = "test-server"))]
use rustls::RootCertStore;
#[cfg(any(test, feature = "test-server"))]
use rustls::client::WebPkiServerVerifier;
#[cfg(any(test, feature = "test-server"))]
use rustls::pki_types::CertificateDer;

/// The settings the tests may change.
#[cfg(any(test, feature = "test-server"))]
#[derive(Default)]
pub(crate) struct Hooks {
    /// The certificates that are trusted when there are any, and nothing else is.
    roots: Mutex<Vec<CertificateDer<'static>>>,
    /// The features (`FEAT`) that servers are taken not to list.
    hidden: Mutex<Vec<String>>,
    /// The limits of a listing, when a test sets smaller ones than the standard.
    limits: Mutex<Option<Limits>>,
}

#[cfg(not(any(test, feature = "test-server")))]
pub(crate) struct Hooks;

impl Hooks {
    pub(crate) fn new() -> Self {
        #[cfg(any(test, feature = "test-server"))]
        {
            Self::default()
        }

        #[cfg(not(any(test, feature = "test-server")))]
        {
            Self
        }
    }

    /// Who is trusted: the system's certificate store, or, in a test that gave some, only those certificates.
    pub(super) fn verifier(
        &self,
        provider: &Arc<CryptoProvider>,
    ) -> Result<Arc<dyn ServerCertVerifier>, rustls::Error> {
        #[cfg(any(test, feature = "test-server"))]
        {
            let roots = self.roots();

            if !roots.is_empty() {
                let mut store = RootCertStore::empty();

                for root in roots.iter() {
                    store.add(root.clone())?;
                }

                let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(store), Arc::clone(provider))
                    .build()
                    .map_err(|error| rustls::Error::General(error.to_string()))?;

                return Ok(verifier);
            }
        }

        Ok(Arc::new(Verifier::new(Arc::clone(provider))?))
    }

    /// The features that servers are taken not to list.
    pub(super) fn hidden(&self) -> Vec<String> {
        #[cfg(any(test, feature = "test-server"))]
        {
            self.hidden_names().clone()
        }

        #[cfg(not(any(test, feature = "test-server")))]
        {
            Vec::new()
        }
    }

    /// What a listing may take: the standard limits, or, in a test that set some, those.
    pub(super) fn limits(&self) -> Limits {
        #[cfg(any(test, feature = "test-server"))]
        {
            self.listing_limits().unwrap_or(Limits::STANDARD)
        }

        #[cfg(not(any(test, feature = "test-server")))]
        {
            Limits::STANDARD
        }
    }
}

#[cfg(any(test, feature = "test-server"))]
impl Hooks {
    /// Trusts the certificate `der` (and no other from now on, not the system's).
    pub(crate) fn trust(&self, der: &[u8]) {
        self.roots().push(CertificateDer::from(der.to_vec()));
    }

    /// Takes servers not to list the features `names` (`MLST`, `EPSV`, ...), whatever they say.
    pub(crate) fn hide(&self, names: &[&str]) {
        self.hidden_names()
            .extend(names.iter().map(|name| name.to_ascii_uppercase()));
    }

    /// Makes the listings of the sites connected from now on take at most `limits`.
    #[cfg(test)]
    pub(crate) fn limit_listing(&self, limits: Limits) {
        *self.limits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(limits);
    }

    fn listing_limits(&self) -> Option<Limits> {
        *self.limits.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn roots(&self) -> MutexGuard<'_, Vec<CertificateDer<'static>>> {
        self.roots.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn hidden_names(&self) -> MutexGuard<'_, Vec<String>> {
        self.hidden.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
