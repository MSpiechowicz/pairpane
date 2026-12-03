//! Stopping the service.

use std::sync::atomic::Ordering;

use super::Link;
use super::ctx::lock;

impl Link {
    /// Stops the service: no new connections are accepted, the open ones are closed and the lock on the data folder is
    /// let go. Every call after this returns [`Error::Closed`](crate::error::Error::Closed).
    pub async fn shutdown(&self) {
        if self.ctx.closed.swap(true, Ordering::AcqRel) {
            return;
        }

        {
            let mut slot = lock(&self.expiry);
            self.ctx.host.cancel();
            if let Some(old) = slot.take() {
                old.abort();
            }
        }
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }

        // The files that waited are taken out of the table, and their removal is started, before the endpoint is closed
        // (which waits for the peers, and may take longer than the app waits for the end): a connection lost from here
        // on is no longer parked (the table checks that the service is closed), so nothing is added to them. A disk
        // that does not answer is not waited for long. They go before the lock on the folder.
        let removing = self.ctx.parking.take_all(&self.ctx.made).start();
        tokio::join!(self.close_endpoint(), removing.finished());

        // A change of the device list that is being written finishes first, and none starts after this (see
        // `Ctx::writer`), so the lock on the folder is let go only when nothing of this service writes in it.
        drop(self.ctx.devices());
        drop(self.ctx.sharing());
        drop(lock(&self.ctx.clip.store));
        lock(&self.folder_lock).take();
    }

    /// Closes the endpoint, which waits for the peers.
    async fn close_endpoint(&self) {
        // Held back while a test says the peers are slow to answer (for a minute at most, so a test that failed does
        // not hold it).
        #[cfg(test)]
        {
            let started = std::time::Instant::now();

            while self.ctx.hooks.hang_close.load(Ordering::Relaxed)
                && started.elapsed() < std::time::Duration::from_secs(60)
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }

        self.ctx.endpoint.close().await;
    }
}
