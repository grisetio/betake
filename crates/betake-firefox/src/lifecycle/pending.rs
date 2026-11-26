use std::pin::Pin;
use std::task::{Context, Poll, ready};

type Parked = Pin<Box<dyn Future<Output = ()>>>;

#[derive(Default)]
pub(super) struct Pending(Option<Parked>);

impl Pending {
    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(super) async fn settle(&mut self) {
        if let Some(parked) = self.0.as_mut() {
            parked.await;
            self.0 = None;
        }
    }

    pub(super) async fn run<F: Future + 'static>(&mut self, work: F) -> F::Output {
        self.settle().await;
        Running {
            pending: self,
            work: Some(Box::pin(work)),
        }
        .await
    }
}

struct Running<'a, F: Future + 'static> {
    pending: &'a mut Pending,
    work: Option<Pin<Box<F>>>,
}

impl<F: Future + 'static> Future for Running<'_, F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        let Some(work) = self.work.as_mut() else {
            return Poll::Pending;
        };
        let output = ready!(work.as_mut().poll(context));
        self.work = None;
        Poll::Ready(output)
    }
}

impl<F: Future + 'static> Drop for Running<'_, F> {
    fn drop(&mut self) {
        if let Some(work) = self.work.take() {
            self.pending.0 = Some(Box::pin(async move {
                drop(work.await);
            }));
        }
    }
}
