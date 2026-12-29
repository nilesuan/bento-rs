//! The program that the tests drive, and the helpers that several of them
//! share: write yours here.

use std::ops::Deref;

/// This program, started in memory. It does all that [`testing::TestApp`]
/// does, which it derefs to: it signs users up, sends requests as them, runs
/// the jobs that they queued, and reads the emails that were sent.
pub struct TestApp(testing::TestApp);

impl TestApp {
    /// The program with its default settings. For others, give
    /// `testing::TestApp::with` its `testing::Options`.
    pub async fn in_memory() -> Self {
        Self(testing::TestApp::of(&server::program()).await)
    }
}

impl Deref for TestApp {
    type Target = testing::TestApp;

    fn deref(&self) -> &testing::TestApp {
        &self.0
    }
}
