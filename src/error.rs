//! Hata türü. install.ps1'deki `Fail` gibi: mesaj kırmızı "ERROR:" ile yazılır ve uygulama 1 koduyla çıkar.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    /// install.ps1'in `Fail "..."` çağrılarının karşılığı: kullanıcıya gösterilecek hazır mesaj.
    #[error("{0}")]
    Fail(String),
    /// Kullanıcı bir onay sorusunu iptal etti (stdin kapandı vb.).
    #[error("Cancelled by the user. Nothing was sent to the phone.")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, AppError>;

/// Kısa yol: `fail("mesaj")` -> `Err(AppError::Fail(..))`
pub fn fail<T>(msg: impl Into<String>) -> Result<T> {
    Err(AppError::Fail(msg.into()))
}
