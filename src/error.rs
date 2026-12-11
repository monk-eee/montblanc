#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("MessagePack: {0}")]
    MessagePack(#[from] rmpv::decode::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, WireError>;

pub fn require(valid: bool, message: &'static str) -> Result<()> {
    if valid {
        Ok(())
    } else {
        Err(WireError::Invalid(message))
    }
}
