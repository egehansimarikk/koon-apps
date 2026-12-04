//! The client of every browser (tab), including those Chromium creates.

use cef::*;

use crate::{tabs, webhid};

wrap_client! {
    pub struct KoonClient;

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(KoonLifeSpan::new())
        }

        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> i32 {
            if source_process != ProcessId::RENDERER {
                return 0;
            }
            match message.and_then(|m| webhid::parse_message(m)) {
                Some(id) => {
                    webhid::denied(id);
                    1
                }
                None => 0,
            }
        }
    }
}

wrap_life_span_handler! {
    struct KoonLifeSpan;

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                tabs::created(browser);
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                tabs::closed(browser);
            }
        }
    }
}
