use thiserror::Error;

#[derive(Debug, Error)]
pub enum FcgError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Config parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("Glob pattern error: {0}")]
    Glob(#[from] globset::Error),
    #[error("Corrupt index: {0}")]
    CorruptIndex(String),
    #[error("Invalid input: {0}")]
    InvalidInput(String),
}
