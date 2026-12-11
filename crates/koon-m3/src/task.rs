//! Background work started by an app's `update`.

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::{FutureExt, Stream, StreamExt};

/// Something only the window can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCommand {
    /// Ends the program.
    Exit,
    Minimize,
    /// Asks the compositor to show the window to the user.
    Attention,
}

pub(crate) enum Effect<M> {
    Future(BoxFuture<'static, M>),
    Stream(BoxStream<'static, M>),
    Message(M),
    Window(WindowCommand),
}

/// What to do after a message: futures and streams whose results come back as
/// messages, and window commands. Dropping a task does nothing.
#[must_use = "a task does nothing unless it is returned to the runtime"]
pub struct Task<M>(pub(crate) Vec<Effect<M>>);

impl<M> Task<M> {
    pub fn none() -> Self {
        Self(Vec::new())
    }

    pub fn done(message: M) -> Self {
        Self(vec![Effect::Message(message)])
    }

    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self {
        Self(tasks.into_iter().flat_map(|t| t.0).collect())
    }

    pub fn window(command: WindowCommand) -> Self {
        Self(vec![Effect::Window(command)])
    }

    pub fn exit() -> Self {
        Self::window(WindowCommand::Exit)
    }

    /// The window commands in this task, for tests.
    pub fn window_commands(&self) -> Vec<WindowCommand> {
        let command = |e: &Effect<M>| if let Effect::Window(c) = e { Some(c.clone()) } else { None };
        self.0.iter().filter_map(command).collect()
    }
}

impl<M: Send + 'static> Task<M> {
    /// Runs `future` on the tokio runtime and maps its result to a message.
    pub fn perform<T: 'static>(
        future: impl Future<Output = T> + Send + 'static,
        map: impl FnOnce(T) -> M + Send + 'static,
    ) -> Self {
        Self(vec![Effect::Future(future.map(map).boxed())])
    }

    /// Maps each item of `stream` to a message.
    pub fn run<T: 'static>(
        stream: impl Stream<Item = T> + Send + 'static,
        map: impl FnMut(T) -> M + Send + 'static,
    ) -> Self {
        Self(vec![Effect::Stream(stream.map(map).boxed())])
    }
}
