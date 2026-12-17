//! Reconciling one account with its server.
//!
//! Every pass compares complete uid lists, so it does not matter what was missed before: a lost
//! connection, a crash, or changes made by another program all heal on the next pass.

use crate::imap::Imap;
use crate::model::*;
use crate::store::Store;
use crate::{MailError, Result};
use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use tokio::sync::Mutex;

pub const HEADER_BATCH: usize = 200;
/// Flags of this many recent messages are compared on every pass, all of them on a full pass.
const RECENT: usize = 2000;
const MAX_ATTEMPTS: i64 = 4;

/// Keeps the syncing and the acting connection of one account from confusing each other.
#[derive(Default)]
pub struct Gate {
    lock: Mutex<()>,
    /// Counts changes we made on the server.
    epoch: AtomicU64,
}

#[derive(Debug, Default)]
pub struct Pass {
    /// Messages not seen before in a mailbox that was already in sync.
    pub new_ids: Vec<i64>,
    pub changed: bool,
    /// Something interfered; look at this mailbox again.
    pub again: bool,
}

pub struct Progress<'a> {
    /// Called after each visible change with (done, total) of the running download.
    pub report: &'a (dyn Fn(usize, usize) + Send + Sync),
    /// Lets more important work interrupt a long download.
    pub interrupted: &'a (dyn Fn() -> bool + Send + Sync),
}

pub async fn sync_folder(store: &Store, gate: &Gate, imap: &mut Imap, folder: &Folder, full: bool, p: &Progress<'_>) -> Result<Pass> {
    let mut pass = Pass::default();
    let (mut missing, known, epoch) = {
        let _g = gate.lock.lock().await;
        let sel = imap.select(&folder.path).await?;
        pass.changed |= store.check_uidvalidity(folder.id, sel.uidvalidity)?;
        let server = if sel.exists == 0 { HashSet::new() } else { imap.all_uids().await? };
        if server.is_empty() && sel.exists > 0 {
            return Err(MailError::Protocol(format!("{} could not be listed.", folder.name)));
        }
        let local = store.uids(folder.id)?;
        let gone: Vec<u32> = local.difference(&server).copied().collect();
        pass.changed |= store.remove_uids(folder.id, &gone)? > 0;
        let missing: Vec<u32> = server.difference(&local).copied().collect();
        let known: Vec<u32> = server.intersection(&local).copied().collect();
        (missing, known, gate.epoch.load(SeqCst))
    };

    // Newest first: that is what people look at while the rest is still coming in.
    missing.sort_unstable_by(|a, b| b.cmp(a));
    let total = missing.len();
    let mut batch = HEADER_BATCH;
    let mut done = 0;
    while done < total {
        if (p.interrupted)() {
            pass.again = true;
            return Ok(pass);
        }
        let chunk = &missing[done..(done + batch).min(total)];
        let _g = gate.lock.lock().await;
        let found = match imap.headers(chunk).await {
            Ok(f) => f,
            Err(MailError::Protocol(e)) if chunk.len() == 1 => {
                log::warn!("skipping unreadable message {} in {}: {e}", chunk[0], folder.name);
                done += 1;
                imap.select(&folder.path).await?;
                continue;
            }
            // Something in this batch cannot be read. Narrow it down.
            Err(MailError::Protocol(_)) => {
                batch = (batch / 4).max(1);
                imap.select(&folder.path).await?;
                continue;
            }
            Err(e) => return Err(e),
        };
        let ins = store.insert_incoming(folder.id, &found)?;
        pass.changed |= !ins.new_ids.is_empty() || ins.adopted > 0;
        if folder.synced {
            pass.new_ids.extend(ins.new_ids);
        }
        done += chunk.len();
        drop(_g);
        (p.report)(done, total);
    }

    let mut known = known;
    known.sort_unstable();
    let range = if full { &known[..] } else { &known[known.len().saturating_sub(RECENT)..] };
    let _g = gate.lock.lock().await;
    if let (Some(a), Some(b)) = (range.first(), range.last()) {
        let flags = imap.flags(&format!("{a}:{b}")).await?;
        pass.changed |= store.update_flags(folder.id, &flags)? > 0;
    }
    if gate.epoch.load(SeqCst) == epoch {
        pass.changed |= store.drop_unmatched(folder.id)? > 0;
    } else {
        pass.again = true;
    }
    store.set_synced(folder.id)?;
    Ok(pass)
}

#[derive(Debug, Default)]
pub struct Played {
    /// Mailboxes that changed on the server and need another look.
    pub dirty: BTreeSet<i64>,
    /// Operations the server would not accept, in words.
    pub rejected: Vec<String>,
}

/// Plays the queued operations in order until the queue is empty.
pub async fn play_ops(store: &Store, gate: &Gate, imap: &mut Imap, account_id: i64) -> Result<Played> {
    let mut out = Played::default();
    loop {
        let ops = store.ops(account_id, 500)?;
        let Some(first) = ops.first() else { return Ok(out) };
        let _g = gate.lock.lock().await;
        let (group, result) = play_group(store, imap, &ops, &mut out.dirty).await?;
        gate.epoch.fetch_add(1, SeqCst);
        match result {
            Ok(()) => {
                for op in group {
                    store.op_done(op)?;
                }
            }
            Err(MailError::Refused(reason)) => {
                let ids: Vec<i64> = group.iter().map(|o| o.id).collect();
                store.ops_failed(&ids)?;
                if first.attempts + 1 >= MAX_ATTEMPTS {
                    for op in &group {
                        store.op_abandoned(op)?;
                    }
                    out.rejected.push(reason);
                } else if group.len() > 1 {
                    // One bad message must not hold back the others: continue one by one.
                    for op in &group {
                        let mut d = BTreeSet::new();
                        let (_, r) = play_group(store, imap, &[(*op).clone()], &mut d).await?;
                        out.dirty.extend(d);
                        match r {
                            Ok(()) => store.op_done(op)?,
                            Err(MailError::Refused(reason)) => {
                                store.op_abandoned(op)?;
                                out.rejected.push(reason);
                            }
                            Err(e) => return Err(e),
                        }
                    }
                } else {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Performs the first operation together with those right behind it that fit the same command.
/// The outer error is about us or the connection, the inner one about the server's answer.
async fn play_group<'a>(
    store: &Store,
    imap: &mut Imap,
    ops: &'a [Op],
    dirty: &mut BTreeSet<i64>,
) -> Result<(Vec<&'a Op>, Result<()>)> {
    let first = &ops[0];
    let Some(msg) = store.message(first.msg_id)? else { return Ok((vec![first], Ok(()))) };

    if let OpKind::Append { folder } = first.kind {
        return Ok((vec![first], append(store, imap, first, &msg, folder, dirty).await));
    }

    let Some(src) = msg.srv_folder_id else {
        // Never uploaded, so there is nothing to change on the server.
        return Ok((vec![first], Ok(())));
    };
    if first.kind == (OpKind::Move { dest: src }) {
        return Ok((vec![first], Ok(())));
    }
    let Some(folder) = store.folder(src)? else { return Ok((vec![first], Ok(()))) };
    if let Err(e) = imap.select_if_needed(&folder.path).await {
        return Ok((vec![first], Err(e)));
    }
    let uid = match msg.uid {
        Some(u) => u,
        None => match imap.find(&msg.message_id).await? {
            Some(u) => {
                store.set_uid(msg.id, u)?;
                u
            }
            None => {
                dirty.insert(src);
                match first.kind {
                    OpKind::Delete => return Ok((vec![first], Ok(()))),
                    // An earlier attempt may have worked without us hearing about it.
                    OpKind::Move { dest } => {
                        if let Some(d) = store.folder(dest)?.filter(|d| !d.pending_create) {
                            imap.select(&d.path).await?;
                            if imap.find(&msg.message_id).await?.is_some() {
                                dirty.insert(dest);
                                return Ok((vec![first], Ok(())));
                            }
                        }
                    }
                    _ => {}
                }
                // It is gone or cannot be identified. The next pass shows what is really there.
                store.op_abandoned(first)?;
                return Ok((vec![], Ok(())));
            }
        },
    };
    let mut group = vec![first];
    let mut uids = vec![uid];
    for op in &ops[1..] {
        if op.kind != first.kind || op.attempts != first.attempts {
            break;
        }
        match store.message(op.msg_id)? {
            Some(MessageMeta { srv_folder_id: Some(f), uid: Some(u), .. }) if f == src => {
                group.push(op);
                uids.push(u);
            }
            _ => break,
        }
    }
    let result = match &first.kind {
        OpKind::Flag { flag, value } => imap.store_flag(&uids, *flag, *value).await,
        OpKind::Delete => imap.delete(&uids).await,
        OpKind::Move { dest } => {
            dirty.insert(*dest);
            match store.folder(*dest)? {
                Some(d) => {
                    let r = async {
                        ensure_exists(store, imap, &d).await?;
                        imap.move_to(&uids, &d.path).await
                    };
                    r.await
                }
                None => Err(MailError::Refused("The mailbox no longer exists.".into())),
            }
        }
        OpKind::Append { .. } => unreachable!("handled above"),
    };
    Ok((group, result))
}

async fn ensure_exists(store: &Store, imap: &mut Imap, f: &Folder) -> Result<()> {
    if f.pending_create {
        imap.create(&f.path).await?;
        store.folder_created(f.id)?;
    }
    Ok(())
}

async fn append(store: &Store, imap: &mut Imap, op: &Op, msg: &MessageMeta, folder: i64, dirty: &mut BTreeSet<i64>) -> Result<()> {
    let Some(f) = store.folder(folder)? else { return Err(MailError::Refused("The mailbox no longer exists.".into())) };
    let Some(raw) = store.body(msg.id)? else { return Ok(()) };
    ensure_exists(store, imap, &f).await?;
    dirty.insert(folder);
    if op.attempts > 0 {
        // The last attempt may have succeeded without us hearing about it.
        imap.select(&f.path).await?;
        if imap.find(&msg.message_id).await?.is_some() {
            return Ok(());
        }
    }
    store.ops_failed(&[op.id])?;
    imap.append(&f.path, Flags { seen: msg.seen, draft: msg.draft, ..Flags::default() }, &raw).await
}

/// Fetches messages completely. Returns how many were stored.
pub async fn fetch_bodies(store: &Store, imap: &mut Imap, folder: &Folder, wanted: &[(i64, u32)]) -> Result<usize> {
    imap.select_if_needed(&folder.path).await?;
    let uids: Vec<u32> = wanted.iter().map(|w| w.1).collect();
    let mut n = 0;
    for (uid, raw) in imap.bodies(&uids).await? {
        if let Some((id, _)) = wanted.iter().find(|w| w.1 == uid) {
            store.save_body(*id, &raw)?;
            n += 1;
        }
    }
    Ok(n)
}
