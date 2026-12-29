use tokio::io::{AsyncRead, AsyncReadExt};

const READ_SIZE: usize = 8 * 1024;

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

    fn add(&mut self, read: &[u8], most: usize) {
        self.bytes.extend_from_slice(read);
        let extra = self.bytes.len().saturating_sub(most);
        self.bytes.drain(..extra);
        self.cut |= extra > 0;
    }
}

pub async fn read_kept(pipe: impl AsyncRead + Unpin, most: usize) -> KeptOutput {
    let mut output = KeptOutput::default();
    read_into(&mut output, Some(pipe), most).await;
    output
}

pub(crate) async fn read_into(
    output: &mut KeptOutput,
    pipe: Option<impl AsyncRead + Unpin>,
    most: usize,
) {
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut read = [0; READ_SIZE];
    while let Ok(count) = pipe.read(&mut read).await
        && count > 0
    {
        output.add(&read[..count], most);
    }
}

pub(crate) async fn read_both(
    output: &mut KeptOutput,
    mut first: Option<impl AsyncRead + Unpin>,
    mut second: Option<impl AsyncRead + Unpin>,
    most: usize,
) {
    let (mut one, mut two) = ([0; READ_SIZE], [0; READ_SIZE]);
    while first.is_some() || second.is_some() {
        tokio::select! {
            count = read_some(&mut first, &mut one), if first.is_some() => {
                output.add(&one[..count], most);
            }
            count = read_some(&mut second, &mut two), if second.is_some() => {
                output.add(&two[..count], most);
            }
        }
    }
}

async fn read_some(pipe: &mut Option<impl AsyncRead + Unpin>, read: &mut [u8]) -> usize {
    let count = match pipe {
        Some(open) => open.read(read).await.unwrap_or(0),
        None => 0,
    };
    if count == 0 {
        *pipe = None;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::KeptOutput;

    fn added(most: usize, parts: &[&str]) -> (String, bool) {
        let mut output = KeptOutput::default();
        for part in parts {
            output.add(part.as_bytes(), most);
        }
        (output.text(), output.cut)
    }

    #[test]
    fn the_end_is_kept_and_a_cut_is_reported() {
        let parts = ["one ", "two ", "three"];
        assert_eq!(added(6, &parts), (" three".to_owned(), true));
    }

    #[test]
    fn output_that_just_fits_is_not_cut() {
        assert_eq!(added(7, &["one ", "two"]), ("one two".to_owned(), false));
    }
}
