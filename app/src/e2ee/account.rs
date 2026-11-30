//! Account data sealed with the user's `account_data_key` (`/api/keys/account-data`):
//! the sticker library (blob ids + per-file keys), synced across the user's devices.
//!
//! Legacy stickers from `GET /api/stickers` still load beside encrypted ones until step 7
//! migrates and wipes them. Encrypted stickers carry ids from [`super::content::EVENT_BASE`]
//! upwards so their ids never collide with legacy rows.

use super::{
    content::{FileRef, EVENT_BASE},
    files, locked, need, now, ready, NOT_READY,
};
use crate::{api, Ctx};
use dioxus::prelude::*;
use proto::{
    e2ee::{AccountData, PutAccountData, Versioned},
    limits, Sticker,
};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};

const LABEL: &str = "goofychat/account/v1";

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct AccountContents {
    next_sticker: i64,
    stickers: Vec<SavedSticker>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct SavedSticker {
    id: i64,
    file: FileRef,
    created_at: i64,
}

impl SavedSticker {
    fn to_sticker(&self) -> Sticker {
        Sticker { id: self.id, media: self.file.media(), created_at: self.created_at }
    }
}

thread_local! {
    static VERSION: Cell<i64> = const { Cell::new(0) };
    static LOADED: Cell<bool> = const { Cell::new(false) };
    static DATA: RefCell<AccountContents> = RefCell::new(AccountContents::default());
}

pub(super) fn reset() {
    VERSION.with(|v| v.set(0));
    LOADED.with(|l| l.set(false));
    DATA.with(|d| *d.borrow_mut() = AccountContents::default());
}

fn open_data(sealed: &str) -> Option<AccountContents> {
    let bytes = crypto::unb64(sealed).ok()?;
    let json = need(|k| k.account_data_key().open_labeled(LABEL, &bytes)).ok()?.ok()?;
    serde_json::from_slice(&json).ok()
}

fn seal_data(contents: &AccountContents) -> Result<String, String> {
    let json = serde_json::to_vec(contents).map_err(|e| e.to_string())?;
    need(|k| crypto::b64(&k.account_data_key().seal_labeled(LABEL, &json)))
}

fn install_remote(version: i64, contents: AccountContents) {
    for item in &contents.stickers {
        files::remember(&item.file);
    }
    VERSION.with(|v| v.set(version));
    LOADED.with(|l| l.set(true));
    DATA.with(|d| *d.borrow_mut() = contents);
}

async fn pull_remote(token: &str) -> Result<(), api::Failure> {
    match api::get::<AccountData>(token, "/api/keys/account-data").await {
        Ok(remote) => {
            let contents = open_data(&remote.data).unwrap_or_default();
            install_remote(remote.version, contents);
            Ok(())
        }
        Err(f) if f.status == 404 => {
            install_remote(0, AccountContents::default());
            Ok(())
        }
        Err(f) => Err(f),
    }
}

/// Loads legacy stickers and (once E2EE is ready) the encrypted sticker library.
pub async fn load_stickers(ctx: Ctx) -> Result<Vec<Sticker>, api::Failure> {
    let token = ctx.token();
    let mut all = match api::get::<Vec<Sticker>>(&token, "/api/stickers").await {
        Ok(list) => list,
        Err(f) if f.status == 404 => vec![],
        Err(f) => return Err(f),
    };
    if !ready() {
        return Ok(all);
    }
    match pull_remote(&token).await {
        Ok(()) => {}
        Err(f) if f.status == 401 => return Err(f),
        Err(_) => {}
    }
    DATA.with(|d| {
        all.extend(d.borrow().stickers.iter().map(SavedSticker::to_sticker));
    });
    Ok(all)
}

async fn mutate<R>(ctx: Ctx, mut edit: impl FnMut(&mut AccountContents) -> Result<R, String>) -> Result<R, String> {
    let lock = locked().await;
    let _guard = lock.lock().await;
    let token = ctx.token();
    if !LOADED.with(Cell::get) {
        if let Err(f) = pull_remote(&token).await {
            if f.status == 401 {
                ctx.fail(f.clone());
            }
            return Err(f.message);
        }
    }
    for _ in 0..3 {
        let mut next = DATA.with(|d| d.borrow().clone());
        let out = edit(&mut next)?;
        let mut refs: Vec<String> = next.stickers.iter().map(|s| s.file.id.clone()).collect();
        refs.sort_unstable();
        refs.dedup();
        let data = seal_data(&next)?;
        let body = PutAccountData { data, expected_version: VERSION.with(Cell::get), refs };
        match api::put::<_, Versioned>(&token, "/api/keys/account-data", &body).await {
            Ok(saved) => {
                install_remote(saved.version, next);
                return Ok(out);
            }
            Err(f) if f.status == 409 => {
                if let Err(f) = pull_remote(&token).await {
                    if f.status == 401 {
                        ctx.fail(f.clone());
                    }
                    return Err(f.message);
                }
            }
            Err(f) => {
                if f.status == 401 {
                    ctx.fail(f.clone());
                }
                return Err(f.message);
            }
        }
    }
    Err("La bibliothèque a changé sur un autre appareil : réessayez.".into())
}

/// Adds `media_id` (an encrypted upload, a friend's sticker, or a legacy sticker copied
/// encrypted) to the encrypted sticker library.
pub async fn add_sticker(ctx: Ctx, media_id: &str) -> Result<Sticker, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let legacy_count = ctx.stickers.peek().iter().filter(|s| s.id < EVENT_BASE).count();
    let file = files::encrypted(ctx, media_id).await?;
    let created_at = now();
    mutate(ctx, |c| {
        if let Some(existing) = c.stickers.iter().find(|s| s.file.id == file.id) {
            return Ok(existing.to_sticker());
        }
        if legacy_count + c.stickers.len() >= limits::STICKERS {
            return Err(format!("Ta bibliothèque est pleine ({} stickers).", limits::STICKERS));
        }
        let highest = c.stickers.iter().map(|s| s.id - EVENT_BASE).max().unwrap_or(0);
        c.next_sticker = c.next_sticker.max(highest) + 1;
        let saved = SavedSticker { id: EVENT_BASE + c.next_sticker, file: file.clone(), created_at };
        let out = saved.to_sticker();
        c.stickers.push(saved);
        Ok(out)
    })
    .await
}

/// Removes encrypted stickers by id; drops any blob that nothing else uses.
pub async fn remove_stickers(ctx: Ctx, ids: &[i64]) -> Result<usize, String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    let (removed, orphans) = mutate(ctx, |c| {
        let mut dropped_blobs = vec![];
        let before = c.stickers.len();
        c.stickers.retain(|s| {
            let keep = !ids.contains(&s.id);
            if !keep {
                dropped_blobs.push(s.file.id.clone());
            }
            keep
        });
        let removed = before - c.stickers.len();
        dropped_blobs.retain(|id| !c.stickers.iter().any(|s| &s.file.id == id));
        dropped_blobs.sort_unstable();
        dropped_blobs.dedup();
        Ok((removed, dropped_blobs))
    })
    .await?;
    let token = ctx.token();
    for blob_id in orphans {
        let _ = api::delete(&token, &format!("/api/blobs/{blob_id}")).await;
    }
    Ok(removed)
}
