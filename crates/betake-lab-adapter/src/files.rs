use std::sync::Arc;

use betake_adapter_protocol::ops;

use crate::backend::Backend;
use crate::input::VisibleInput;
use crate::page::Runner;
use crate::reads::{element_failure, scoped};
use crate::refusal::Refusal;
use crate::server::Shared;

pub(crate) const UPLOAD_MAX_BYTES: usize = 25 * 1024 * 1024;
const UPLOAD_MAX_NAME_BYTES: usize = 255;
const UNRECEIVABLE: &str = "the file has a name or size a page cannot receive";
const NO_FILE_CHOOSER: &str = "the element is no file input and opened no file chooser";
const UPLOAD_FAILURE: &str = "the file could not be given to the element";

fn receivable(name: &str, bytes: usize) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\0'])
        && name.len() <= UPLOAD_MAX_NAME_BYTES
        && bytes <= UPLOAD_MAX_BYTES
}

pub(crate) async fn upload<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Upload,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    if !receivable(&call.file.name, call.file.content.len()) {
        return Err(Refusal::InvalidTarget(UNRECEIVABLE));
    }
    let target = scoped(&call.target)?;
    let _serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    match runner.upload(&target, call.file, || visible.mark()).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Refusal::InvalidTarget(NO_FILE_CHOOSER)),
        Err(ran) => Err(element_failure(&runner, ran, Some(&target), UPLOAD_FAILURE).await),
    }
}

#[cfg(test)]
mod tests {
    use super::{UPLOAD_MAX_BYTES, receivable};

    #[test]
    fn a_file_a_page_cannot_receive_is_refused_before_it_reaches_the_engine() {
        assert!(receivable("report.pdf", UPLOAD_MAX_BYTES));
        assert!(receivable(&"é".repeat(127), 0));
        for name in ["", ".", "..", "a/b", "a\0b", &"é".repeat(128)] {
            assert!(!receivable(name, 0), "{name:?}");
        }
        assert!(!receivable("big.bin", UPLOAD_MAX_BYTES + 1));
    }
}
