//! Silent push (SYNC_DESIGN §8.1): wakes a device in the background. The
//! body is the account head `seq` only.
//!
//! Devices register their APNs or FCM token with `POST /v1/push/register`.
//! After a commit that stored new events, the server sends the new head to
//! every other device of the account that has a token.
//!
//! [`LogSender`] only logs. Real APNs and FCM senders need the account's
//! credentials (an APNs auth key, a Firebase service account) and plug in
//! through [`PushSender`].

use std::future::Future;
use std::pin::Pin;

use inza_sync::types::{AccountId, DeviceId, Seq};

/// A push platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Apns,
    Fcm,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Apns => "apns",
            Platform::Fcm => "fcm",
        }
    }

    pub fn parse(s: &str) -> Option<Platform> {
        match s {
            "apns" => Some(Platform::Apns),
            "fcm" => Some(Platform::Fcm),
            _ => None,
        }
    }
}

/// One silent push.
#[derive(Clone, Debug)]
pub struct PushMessage {
    pub account: AccountId,
    pub device: DeviceId,
    pub platform: Platform,
    pub token: String,
    pub head: Seq,
}

/// Why a push failed.
#[derive(Debug)]
pub enum PushError {
    /// The token is no longer valid (APNs 410, FCM `UNREGISTERED`). The
    /// server removes it.
    Unregistered,
    Other(String),
}

pub type PushFuture<'a> = Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;

/// Sends silent pushes through APNs and FCM.
pub trait PushSender: Send + Sync + 'static {
    fn send<'a>(&'a self, msg: &'a PushMessage) -> PushFuture<'a>;
}

/// Logs each push and sends nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct LogSender;

impl PushSender for LogSender {
    fn send<'a>(&'a self, msg: &'a PushMessage) -> PushFuture<'a> {
        Box::pin(async move {
            tracing::info!(
                account = %msg.account.0,
                device = %msg.device,
                platform = msg.platform.as_str(),
                head = msg.head,
                "silent push (logging sender, not delivered)"
            );
            Ok(())
        })
    }
}
