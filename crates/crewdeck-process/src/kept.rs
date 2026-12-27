use tokio::io::{AsyncRead, AsyncReadExt};

const READ_SIZE: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    Start(usize),
    End(usize),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptOutput {
    pub bytes: Vec<u8>,
    pub cut: bool,
}

impl KeptOutput {
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    fn add(&mut self, read: &[u8], kept: Kept) {
        match kept {
            Kept::Start(most) => {
                let fits = read.len().min(most.saturating_sub(self.bytes.len()));
                self.bytes.extend_from_slice(&read[..fits]);
                self.cut |= fits < read.len();
            }
            Kept::End(most) => {
                self.bytes.extend_from_slice(read);
                let extra = self.bytes.len().saturating_sub(most);
                self.bytes.drain(..extra);
                self.cut |= extra > 0;
            }
        }
    }
}

pub async fn read_kept(pipe: impl AsyncRead + Unpin, kept: Kept) -> KeptOutput {
    let mut output = KeptOutput::default();
    read_into(&mut output, Some(pipe), kept).await;
    output
}

pub(crate) async fn read_into(
    output: &mut KeptOutput,
    pipe: Option<impl AsyncRead + Unpin>,
    kept: Kept,
) {
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut read = [0; READ_SIZE];
    while let Ok(count) = pipe.read(&mut read).await
        && count > 0
    {
        output.add(&read[..count], kept);
    }
}

#[cfg(test)]
mod tests {
    use super::{Kept, KeptOutput};

    fn added(kept: Kept, parts: &[&str]) -> (String, bool) {
        let mut output = KeptOutput::default();
        for part in parts {
            output.add(part.as_bytes(), kept);
        }
        (output.text(), output.cut)
    }

    #[test]
    fn the_start_or_the_end_is_kept_and_a_cut_is_reported() {
        let parts = ["one ", "two ", "three"];
        assert_eq!(added(Kept::Start(6), &parts), ("one tw".to_owned(), true));
        assert_eq!(added(Kept::End(6), &parts), (" three".to_owned(), true));
    }

    #[test]
    fn output_that_just_fits_is_not_cut() {
        let parts = ["one ", "two"];
        for kept in [Kept::Start(7), Kept::End(7)] {
            assert_eq!(added(kept, &parts), ("one two".to_owned(), false));
        }
    }
}
