//! File operations through the Windows shell copy engine (IFileOperation): same behavior as
//! Explorer (recycle bin, undo record, conflict dialogs, elevation prompts when needed).
//! Blocking — call from a worker thread.
//!
//! The engine is the shell's: with no shell window running it never finishes (seen without Explorer: the engine's own progress window
//! sat on the screen for ever). So every operation first asks `engine_guard::plan`: the engine when a shell window exists (run on a
//! thread of its own with a time limit for its start), a plain file call where one does the same thing (rename, permanent delete), and
//! a true refusal ([`NoShellEngine`]) for what only the shell can do (the Recycle Bin, names the shell makes). See `engine_guard.rs`.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_DEST, COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_USER_CANCELLED, FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI,
    FOF_RENAMEONCOLLISION, FOFX_ADDUNDORECORD, FOFX_RECYCLEONDELETE, FOFX_SHOWELEVATIONPROMPT, FileOperation, IFileOperation,
    IShellItem, SHCreateItemFromParsingName,
};
use windows::core::PCWSTR;

use crate::engine_guard::{self as guard, Life, NoShellEngine, Op, Plan};
use crate::shell::ensure_com;
use crate::wide::wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Copy,
    Move,
}

fn item(p: &Path) -> anyhow::Result<IShellItem> {
    let w = crate::wide::shell_name(p);
    match unsafe { SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None) } {
        Ok(item) => Ok(item),
        // a phone's item the shell does not take back by its name (issue 221): found by walking down to it
        Err(_) if crate::shellfolder::is_namespace_name(&p.to_string_lossy()) => crate::shellfolder::bind(&p.to_string_lossy()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn new_op(flags: u32) -> anyhow::Result<IFileOperation> {
    ensure_com();
    let op: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL)? };
    unsafe { op.SetOperationFlags(FILEOPERATION_FLAGS(flags))? };
    let owner = DIALOG_OWNER.load(std::sync::atomic::Ordering::Relaxed);
    if owner != 0 {
        let hwnd = windows::Win32::Foundation::HWND(owner as *mut _);
        if unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)) }.as_bool() {
            let _ = unsafe { op.SetOwnerWindow(hwnd) };
        }
    }
    Ok(op)
}

/// The window the shell engine's own windows (Replace or Skip, "Destination Folder Access Denied", its progress) belong to: the
/// app's window the user used last ([`set_dialog_owner`]).
///
/// WHY (issue 187: replacing a file in `C:\Program Files (x86)` "nothing happened", the job stayed "processing" in the Status
/// Center). Such a file is handed to the shell engine, which asks for administrator rights in a window of its own; with no owner
/// that window opened BEHIND rustyfiles (tried: `#32770` "Destination Folder Access Denied", owner none, not in front), and the job
/// waited for an answer nobody could see.
static DIALOG_OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Remembers the app's window in front, for the shell engine's windows ([`DIALOG_OWNER`]).
pub fn set_dialog_owner(hwnd: isize) {
    DIALOG_OWNER.store(hwnd, std::sync::atomic::Ordering::Relaxed);
}

/// A tracker nobody listens to and nobody cancels (the untracked operations still attach the progress sink: it is how the supervisor
/// learns that the engine started).
fn quiet_tracker() -> Arc<Tracker> {
    Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))))
}

/// Runs an engine job under supervision (a thread of its own, a limit for its start); the job is given the flag the sink raises.
fn engine<T: Send + 'static>(op: Op, job: impl FnOnce(Arc<Life>) -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    let life = Life::new();
    let seen = life.clone();
    guard::supervise(op, life, move || job(seen))
}

/// The answer for an operation that only the shell can do: the engine, or a refusal that says why.
fn needs_shell(op: Op) -> anyhow::Result<()> {
    match guard::plan(op, guard::shell_present()) {
        Plan::Refuse => Err(NoShellEngine { op }.into()),
        _ => Ok(()),
    }
}

/// Copies `sources` into `dest_dir` with the shell's engine and the given FOF_* flags (no undo
/// record unless the flags ask for one).
pub fn shell_copy(sources: &[PathBuf], dest_dir: &Path, flags: u32) -> anyhow::Result<()> {
    needs_shell(Op::Copy)?;
    let (sources, dest_dir) = (sources.to_vec(), dest_dir.to_path_buf());
    engine(Op::Copy, move |life| {
        let op = new_op(flags)?;
        let dest = item(&dest_dir)?;
        for s in &sources {
            let it = item(s)?;
            life.beat();
            unsafe { op.CopyItem(&it, &dest, PCWSTR::null(), None)? };
        }
        anyhow::ensure!(perform_tracked(&op, quiet_tracker(), life)?, "the copy was aborted");
        Ok(())
    })
}

/// Deletes `paths` with the shell's engine alone, to the Recycle Bin (`recycle`) or for good, without progress UI, prompts or an
/// undo record: the comparison for our own Recycle Bin and permanent delete in the speed test. Returns (item, its place in the bin)
/// for what went to the Recycle Bin, so the test can take its own items out of the user's bin again.
pub fn shell_delete_quiet(paths: &[PathBuf], recycle: bool) -> anyhow::Result<Vec<(PathBuf, PathBuf)>> {
    use windows::Win32::UI::Shell::FOF_NO_UI;
    let op_kind = if recycle { Op::RecycleDelete } else { Op::PermanentDelete };
    needs_shell(op_kind)?;
    let flags = FOF_NO_UI.0 as u32 | if recycle { FOF_ALLOWUNDO.0 as u32 | FOFX_RECYCLEONDELETE.0 } else { 0 };
    let paths = paths.to_vec();
    let tracker = quiet_tracker();
    let t = tracker.clone();
    engine(op_kind, move |life| {
        let op = new_op(flags)?;
        for p in &paths {
            unsafe { op.DeleteItem(&item(p)?, None)? };
            life.beat();
        }
        anyhow::ensure!(perform_tracked(&op, t, life)?, "the delete was aborted");
        Ok(())
    })?;
    let done = tracker.results.lock().unwrap().clone();
    Ok(done)
}

/// Moves `sources` into `dest_dir` with the shell's engine alone, without progress UI, prompts or an undo record: the comparison
/// for our own move in the speed test.
pub fn shell_move_quiet(sources: &[PathBuf], dest_dir: &Path) -> anyhow::Result<()> {
    use windows::Win32::UI::Shell::FOF_NO_UI;
    needs_shell(Op::Move)?;
    let (sources, dest_dir) = (sources.to_vec(), dest_dir.to_path_buf());
    engine(Op::Move, move |life| {
        let op = new_op(FOF_NO_UI.0 as u32 | FOF_NOCONFIRMMKDIR.0 as u32)?;
        let dest = item(&dest_dir)?;
        for s in &sources {
            let it = item(s)?;
            life.beat();
            unsafe { op.MoveItem(&it, &dest, PCWSTR::null(), None)? };
        }
        anyhow::ensure!(perform_tracked(&op, quiet_tracker(), life)?, "the move was aborted");
        Ok(())
    })
}

/// Copy or move into `dest_dir`. Pasting into the same folder makes "x - Kopya" names.
pub fn transfer(kind: Transfer, sources: &[PathBuf], dest_dir: &Path) -> anyhow::Result<bool> {
    let same_dir = sources.iter().all(|s| s.parent() == Some(dest_dir));
    if kind == Transfer::Move && same_dir {
        return Ok(true); // moving onto itself: no-op
    }
    let mut flags = FOF_ALLOWUNDO.0 as u32 | FOF_NOCONFIRMMKDIR.0 as u32 | FOFX_ADDUNDORECORD.0;
    if same_dir {
        flags |= FOF_RENAMEONCOLLISION.0 as u32;
    }
    transfer_through_engine(kind, sources, dest_dir, flags, quiet_tracker())
}

/// The engine part of every transfer: `flags` as the caller wants them, `tracker` the one the sink reports to.
fn transfer_through_engine(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, flags: u32, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    let op_kind = if kind == Transfer::Copy { Op::Copy } else { Op::Move };
    needs_shell(op_kind)?;
    let run = move |sources: &[PathBuf], extra: u32, tracker: Arc<Tracker>| {
        let (sources, dest_dir) = (sources.to_vec(), dest_dir.to_path_buf());
        engine(op_kind, move |life| {
            let op = new_op(flags | extra)?;
            let dest = item(&dest_dir)?;
            for s in &sources {
                let it = item(s)?;
                life.beat();
                unsafe {
                    match kind {
                        Transfer::Copy => op.CopyItem(&it, &dest, PCWSTR::null(), None)?,
                        Transfer::Move => op.MoveItem(&it, &dest, PCWSTR::null(), None)?,
                    }
                }
            }
            perform_tracked(&op, tracker, life)
        })
    };
    // (a copy leaves its sources where they are, so what is left to do cannot be told from them: copies as before)
    match kind {
        Transfer::Move if tracker.in_use.is_some() => quietly(sources.to_vec(), Held::Move, 0, tracker, run),
        _ => run(sources, 0, tracker),
    }
}

/// The user said "No" (or closed the window, or pressed Esc) to a question of the engine's own (issue 2832: a file too large for
/// the Recycle Bin gets "permanently delete?"): `ERROR_CANCELLED` comes from the cancelled call, `COPYENGINE_E_USER_CANCELLED`
/// from the item's own result.
fn declined(hr: HRESULT) -> bool {
    hr == ERROR_CANCELLED.to_hresult() || hr == COPYENGINE_E_USER_CANCELLED
}

/// The item needs rights this process does not have: the pass with the engine's own windows asks for them (the administrator
/// window, then UAC). `COPYENGINE_E_ACCESS_DENIED_SRC` is what a file in Program Files gets in the quiet pass.
fn needs_rights(hr: HRESULT) -> bool {
    hr == COPYENGINE_E_ACCESS_DENIED_SRC || hr == COPYENGINE_E_ACCESS_DENIED_DEST || hr == HRESULT(0x80070005_u32 as i32) || hr == HRESULT(0x800702E4_u32 as i32)
}

/// Whether the quiet pass's outcome is final, so that nothing is tried again: the user declined a question of the engine's, or
/// the engine aborted for a reason no second pass cures. Issue 3622 (1.3.0): every aborted pass counted as a decline, and a quiet
/// pass that meets a file in Program Files is aborted too (measured: `Ok(false)` with 0x80270021, `denied_delete_quiet_look`), so
/// such a delete ended as "Cancelled" with no administrator question at all. An item that needs rights, or one another program
/// holds, goes on to the next pass as it did before 1.3.0.
fn final_after_quiet(aborted: bool, failures: &[HRESULT]) -> bool {
    if failures.iter().any(|h| declined(*h)) {
        return true;
    }
    aborted && !failures.iter().any(|h| needs_rights(*h) || in_use(*h))
}

/// A delete or a move with the shell's error windows off (`FOF_NOERRORUI`). When items another program holds were left, the app is
/// asked (`Tracker::in_use`, its own "in use" window, which may close those programs) and the items still there are tried again;
/// when other items failed (one that needs administrator rights), the ones still there go once more through the engine with its own
/// windows, as before. What is "left" is told by what still exists of the items asked for: a deleted or moved item is gone from there.
/// `retry_extra`: flags for that last pass (a delete's question was already answered in the first one).
fn quietly(
    mut items: Vec<PathBuf>,
    held: Held,
    retry_extra: u32,
    tracker: Arc<Tracker>,
    run: impl Fn(&[PathBuf], u32, Arc<Tracker>) -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    loop {
        tracker.failures.lock().unwrap().clear();
        let r = run(&items, FOF_NOERRORUI.0 as u32, tracker.clone());
        let failures = std::mem::take(&mut *tracker.failures.lock().unwrap());
        if failures.is_empty() || tracker.cancel.load(Ordering::Relaxed) {
            return r;
        }
        // The user said "No" to the engine's own question (issue 2832: a file too large for the Recycle Bin is asked "permanently
        // delete?", and "No" or a closed window came back here to be retried with "yes to all" below: the file was deleted for
        // good). A decline is final: what is left stays where it is. (`Ok(false)` is the engine's "operations were aborted".)
        // An aborted pass is NOT a decline when what stopped it is an item the next pass can still do (issue 3622, see
        // `final_after_quiet`).
        let codes: Vec<HRESULT> = failures.iter().map(|(h, _)| *h).collect();
        if final_after_quiet(matches!(&r, Ok(false)), &codes) {
            return r;
        }
        let left: Vec<PathBuf> = items.iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).cloned().collect();
        log::info!("{held:?}: {} failure(s) {:?}, {} item(s) left", failures.len(), failures.iter().map(|(h, _)| h.0).collect::<Vec<_>>(), left.len());
        if left.is_empty() {
            return r;
        }
        if failures.iter().any(|(h, _)| in_use(*h)) {
            if let Some(ask) = &tracker.in_use {
                if ask(&left, held) {
                    items = left;
                    continue;
                }
                // Skipped: the rest is done already (the engine did everything it could before the question), so this is no
                // cancel. Said as it is (a Discord report: the card said "Cancelled" although the rest had been deleted). The card's own
                // Stop meanwhile is a cancel still.
                if tracker.cancel.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                return Err(HeldSkipped { held, left }.into());
            }
        }
        return run(&left, retry_extra, tracker);
    }
}

/// The flags of a delete to the Recycle Bin. The confirmation is answered here: whether the app asks before a delete is
/// its own setting, so the question Explorer asks when its recycle confirmation is on must not appear as well (issue 2875).
///
/// That answer is "yes" to EVERY question, also to the one Windows asks when an item cannot go to the bin and would be deleted for
/// good: such an item is therefore stopped before the engine touches it and asked about on its own ([`recycle_asking`], issue 3806).
fn recycle_flags() -> u32 {
    FOF_ALLOWUNDO.0 as u32 | FOFX_RECYCLEONDELETE.0 | FOFX_ADDUNDORECORD.0 | FOF_NOCONFIRMATION.0 as u32
}

/// The engine's word, in what it tells its sink before a delete, that the item goes to the Recycle Bin
/// (`TSF_DELETE_RECYCLE_IF_POSSIBLE`). Without it the item is about to be deleted for good.
const WILL_BE_RECYCLED: u32 = 0x80;

/// What one pass of the engine over some items came to.
enum Pass {
    /// It ran: whether everything was done.
    Done(bool),
    /// It was ended before its first item, because the engine was about to delete for good.
    Refused,
}

/// Sends to the Recycle Bin everything of `paths` that the bin takes, and collects what it does not take in `spared`, deleting
/// nothing for good. `pass` is one try of the engine over some items.
///
/// WHY the halving (measured, `nuke_warning_look`): the engine decides "for good" for a whole pass, not per item. With one file
/// on a network path among three, the FIRST item was announced as "not recycled" although it is recycled when asked for alone. So
/// a refused pass says only that something in it does not fit. The items on a drive without a bin (`no_bin`) are known and set
/// aside first; what is left is tried in halves, and a single item that is refused is one the bin does not take (too large).
/// Pure but for `pass` and `there`.
fn recycle_what_fits(
    paths: &[PathBuf],
    pass: &mut dyn FnMut(&[PathBuf]) -> anyhow::Result<Pass>,
    no_bin: &dyn Fn(&Path) -> bool,
    there: &dyn Fn(&Path) -> bool,
    spared: &mut Vec<PathBuf>,
) -> anyhow::Result<bool> {
    fn halves(items: Vec<PathBuf>, refused: bool, pass: &mut dyn FnMut(&[PathBuf]) -> anyhow::Result<Pass>, there: &dyn Fn(&Path) -> bool, spared: &mut Vec<PathBuf>) -> anyhow::Result<bool> {
        if items.is_empty() {
            return Ok(true);
        }
        if !refused {
            match pass(&items)? {
                Pass::Done(ok) => return Ok(ok),
                Pass::Refused => {}
            }
        }
        // (a refused pass has touched nothing as measured; should an engine have done part of it, that part is not asked for again)
        let mut still: Vec<PathBuf> = items.into_iter().filter(|p| there(p)).collect();
        if still.len() <= 1 {
            spared.extend(still);
            return Ok(true);
        }
        let second = still.split_off(still.len() / 2);
        // (a half that was cancelled or stopped ends the work: the rest is not started behind the user's back)
        Ok(halves(still, false, pass, there, spared)? && halves(second, false, pass, there, spared)?)
    }
    // (nothing fits: every item was set aside as too large before this call, and a pass over zero items is an engine error,
    //  E_UNEXPECTED, not a refusal; returning it here would stop the caller from asking about the spared items at all)
    if paths.is_empty() {
        return Ok(true);
    }
    match pass(paths)? {
        Pass::Done(ok) => return Ok(ok),
        Pass::Refused => {}
    }
    let (without, rest): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().filter(|p| there(p)).cloned().partition(|p| no_bin(p));
    // (nothing was set aside: the same items would only be refused again, so they go straight to the halving)
    let refused = without.is_empty();
    spared.extend(without);
    halves(rest, refused, pass, there, spared)
}

/// A delete to the Recycle Bin that never deletes for good without asking (issue 3806: a 100 GB file, too large for the bin, was
/// gone without a word, because the app's own "yes" to the engine's questions, [`recycle_flags`], answered that one too; and with
/// it everything else that was selected, see [`recycle_what_fits`]).
///
/// The engine says before each item whether it will be recycled; a pass that would delete for good is ended there, before it
/// touches anything (measured: `FOF_WANTNUKEWARNING`, which the documentation names for this, changes nothing with this engine).
/// What the bin takes is recycled, and what it does not take then goes through the engine WITHOUT the app's "yes"
/// (`run(.., true)`): Windows asks its own "delete permanently?" for those items, as File Explorer does, and "No" leaves them
/// where they are.
///
/// TOO LARGE FOR THE BIN (issue 3806 again, on 1.3.2: a 93.8 GB file, a bin of about 95 GB): the engine's word before each item is
/// not to be trusted for that case. Measured with a 150 GB sparse file between two small ones (`nuke_warning_look`, RF_3806_BIG):
/// the big one was announced "not recycled", refused, and then TRIED AGAIN with the "recycled" word and deleted for good, and the
/// small one before it, announced "recycled", did not reach the bin either. So an item larger than its drive's bin takes is set
/// aside BEFORE the engine sees anything (`bin_accepts`, the same rule as the fast Recycle Bin's), and asked about with the rest.
fn recycle_asking(paths: &[PathBuf], tracker: &Arc<Tracker>, run: impl Fn(&[PathBuf], bool) -> anyhow::Result<bool>) -> anyhow::Result<bool> {
    let (too_large, fits): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| too_large_for_bin(p));
    if !too_large.is_empty() {
        log::info!("recycle: {} item(s) larger than the Recycle Bin takes are asked about before anything is deleted", too_large.len());
    }
    let mut spared: Vec<PathBuf> = too_large;
    tracker.spare_unrecyclable.store(true, Ordering::Relaxed);
    let result = recycle_what_fits(
        &fits,
        &mut |items: &[PathBuf]| {
            tracker.unrecyclable.lock().unwrap().clear();
            let r = run(items, false);
            if std::mem::take(&mut *tracker.unrecyclable.lock().unwrap()).is_empty() { r.map(Pass::Done) } else { Ok(Pass::Refused) }
        },
        &|p: &Path| !crate::organize::on_fixed_drive(p) || crate::organize::bin_settings(p).disabled,
        &|p: &Path| p.symlink_metadata().is_ok(),
        &mut spared,
    );
    tracker.spare_unrecyclable.store(false, Ordering::Relaxed);
    if spared.is_empty() || tracker.cancel.load(Ordering::Relaxed) || !matches!(result, Ok(true)) {
        return result;
    }
    run(&spared, true)
}

/// Whether `p` is on a fixed drive whose Recycle Bin is on but would not take an item of its size (see [`recycle_asking`]). A drive
/// without a bin is not this: [`recycle_what_fits`] sets those aside its own way.
fn too_large_for_bin(p: &Path) -> bool {
    if !crate::organize::on_fixed_drive(p) {
        return false;
    }
    let settings = crate::organize::bin_settings(p);
    !settings.disabled && !crate::organize::bin_accepts(settings, crate::fastrecycle::size_of_parallel(p).0)
}

/// Delete to the recycle bin (`permanent = false`) or permanently (Windows asks for confirmation).
pub fn delete(paths: &[PathBuf], permanent: bool) -> anyhow::Result<bool> {
    let flags = if permanent { 0 } else { recycle_flags() };
    delete_through_engine(paths, permanent, flags, quiet_tracker())
}

/// The engine part of every delete. With no shell: a permanent delete is our own parallel delete alone (what it cannot remove is an
/// error that says so), the Recycle Bin is refused.
fn delete_through_engine(paths: &[PathBuf], permanent: bool, flags: u32, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    // An item named like a device (`nul`) is removed here by its `\\?\` name: neither the engine nor a plain file call reaches it
    // ([`device_named`]). Only for a permanent delete: the Recycle Bin cannot take such an item.
    let rest: Vec<PathBuf>;
    let paths = if permanent && paths.iter().any(|p| device_named(p)) {
        for p in paths.iter().filter(|p| device_named(p)) {
            remove_device_named(p)?;
            if let Some(dir) = p.parent() {
                crate::shell::notify_updated(dir);
            }
        }
        rest = paths.iter().filter(|p| !device_named(p)).cloned().collect();
        if rest.is_empty() {
            return Ok(true);
        }
        &rest[..]
    } else {
        paths
    };
    let op_kind = if permanent { Op::PermanentDelete } else { Op::RecycleDelete };
    if guard::plan(op_kind, guard::shell_present()) == Plan::Own {
        let threads = crate::fastdelete::threads_for(paths);
        let done = crate::fastdelete::delete_without_shell(paths, tracker.clone(), threads)?;
        if !done && !tracker.cancel.load(Ordering::Relaxed) {
            // (something may well have been deleted already: this is not the "nothing was changed" refusal)
            return Err(guard::PartlyDone { op: Op::PermanentDelete, left: None }.into());
        }
        return Ok(done);
    }
    needs_shell(op_kind)?;
    let run_once = move |paths: &[PathBuf], flags: u32, tracker: Arc<Tracker>| {
        let paths = paths.to_vec();
        engine(op_kind, move |life| {
            let op = new_op(flags)?;
            for p in &paths {
                unsafe { op.DeleteItem(&item(p)?, None)? };
                life.beat();
            }
            perform_tracked(&op, tracker, life)
        })
    };
    // (to the Recycle Bin: what the bin will not take is asked about, never deleted for good on the app's own "yes", issue 3806)
    let run = move |paths: &[PathBuf], extra: u32, tracker: Arc<Tracker>| -> anyhow::Result<bool> {
        if permanent {
            return run_once(paths, flags | extra, tracker);
        }
        recycle_asking(paths, &tracker, |items, ask| {
            let flags = if ask { flags & !(FOF_NOCONFIRMATION.0 as u32) } else { flags };
            run_once(items, flags | extra, tracker.clone())
        })
    };
    // The pass with the engine's own windows, for what needs administrator rights, asks no second "Are you sure?": the first pass
    // asked it already (issue 1498: a permanent delete in C:\ asked it twice before Windows' admin window and UAC). The elevation
    // prompt stays (FOFX_SHOWELEVATIONPROMPT), only the confirmation is answered. That "no second question" is for a permanent
    // delete only (issue 2832): a delete to the Recycle Bin that failed — the bin will not take an item, and Windows asks
    // "permanently delete?" — must keep the question, because "yes to all" here was deleting for good what the user only wanted
    // recycled, also after they had answered "No" (or closed the window) once already.
    let confirm = if permanent { FOF_NOCONFIRMATION.0 as u32 } else { 0 };
    let retry = confirm | FOFX_SHOWELEVATIONPROMPT.0;
    if tracker.in_use.is_some() { quietly(paths.to_vec(), Held::Delete, retry, tracker, run) } else { run(paths, 0, tracker) }
}

/// Whether Windows reads the full path `p` as a device instead of the file of that name: `C:\x\nul` means `\\.\nul` (on Windows 10
/// also `con`, `aux`, `com1`…, with or without an extension). Such a file can exist all the same (made by its `\\?\` name: a
/// script's `> nul` run in Git Bash leaves one), and then no plain file call and no shell item reaches it: it was listed and could
/// not be deleted. Asked of Windows itself, as the names differ between its versions. Reads no disk.
pub fn device_named(p: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::GetFullPathNameW;
    let w = wide(p);
    let (dev, verbatim): (Vec<u16>, Vec<u16>) = (r"\\.\".encode_utf16().collect(), r"\\?\".encode_utf16().collect());
    // (a path that is a device's or a `\\?\` one already says what it means; a shell name or an FTP address is no path)
    if !p.is_absolute() || w.starts_with(&dev) || w.starts_with(&verbatim) {
        return false;
    }
    // a device's name is short (`\\.\CONIN$`): a longer answer does not fit and is not one
    let mut full = [0u16; 16];
    let n = unsafe { GetFullPathNameW(PCWSTR(w.as_ptr()), Some(&mut full), None) } as usize;
    n > 0 && n < full.len() && full.starts_with(&dev)
}

/// Removes an item [`device_named`] for good, by its `\\?\` name, which Windows takes as written.
fn remove_device_named(p: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    let mut w = crate::wide::long_path(p);
    w.pop(); // NUL
    let p = PathBuf::from(std::ffi::OsString::from_wide(&w));
    if std::fs::symlink_metadata(&p)?.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) }
}

pub fn rename(path: &Path, new_name: &str) -> anyhow::Result<bool> {
    if guard::plan(Op::Rename, guard::shell_present()) == Plan::Own {
        // no shell: the same rename as a plain file call, failing instead of replacing; the app's own undo list records it as before
        let to = path.with_file_name(new_name);
        log::info!("rename: no shell window, renaming directly");
        rename_no_replace(path, &to)?;
        return Ok(true);
    }
    // First with the shell's error windows off: an item another program holds comes back as `InUse`, and the app says so in its own
    // window, naming the programs (Windows' "Folder In Use" came up instead of ours). Any other failure (a folder
    // that needs administrator rights) goes through the shell's own windows again, as before.
    let tracker = quiet_tracker();
    let quiet = {
        let (path, new_name, tracker) = (path.to_path_buf(), new_name.to_string(), tracker.clone());
        engine(Op::Rename, move |life| rename_op(&path, &new_name, FOF_NOERRORUI.0 as u32, tracker, life))
    };
    let failures = tracker.failures.lock().unwrap().clone();
    log::debug!("rename: quiet try {quiet:?}, failures {failures:?}");
    match quiet {
        Ok(true) if failures.is_empty() => Ok(true),
        Err(e) if failures.iter().any(|(h, _)| in_use(*h)) || e.downcast_ref::<windows::core::Error>().is_some_and(|w| in_use(w.code())) => Err(InUse.into()),
        _ if failures.iter().any(|(h, _)| in_use(*h)) => Err(InUse.into()),
        Ok(false) if failures.is_empty() => Ok(false),
        _ => {
            let (path, new_name) = (path.to_path_buf(), new_name.to_string());
            engine(Op::Rename, move |life| rename_op(&path, &new_name, 0, quiet_tracker(), life))
        }
    }
}

fn rename_op(path: &Path, new_name: &str, extra: u32, tracker: Arc<Tracker>, life: Arc<Life>) -> anyhow::Result<bool> {
    // No progress window (FOF_SILENT; the error and administrator windows of the second pass still come): for a rename the engine
    // opened one owned by our window, which took the foreground for a moment, so the window lost the keyboard and the next item's
    // rename box after Tab closed, and the second Enter of "rename, then open" went nowhere (issue 1123).
    let op = new_op(FOF_ALLOWUNDO.0 as u32 | FOFX_ADDUNDORECORD.0 | FOF_SILENT.0 as u32 | extra)?;
    let w = wide(new_name);
    unsafe { op.RenameItem(&item(path)?, PCWSTR(w.as_ptr()), None)? };
    perform_tracked(&op, tracker, life)
}

/// An item is open in another program (or held by one), so it can't be renamed, moved or deleted now: where the shell's engine
/// would have shown its "File In Use" / "Folder In Use" window, the app shows its own (`rf_win::lockers` names the programs).
#[derive(Debug)]
pub struct InUse;

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the item is open in another program")
    }
}

impl std::error::Error for InUse {}

/// The engine's and Windows' codes for an item another program holds.
pub fn in_use(hr: HRESULT) -> bool {
    use windows::Win32::UI::Shell::{COPYENGINE_E_SHARING_VIOLATION_DEST, COPYENGINE_E_SHARING_VIOLATION_SRC};
    const SHARING_VIOLATION: HRESULT = HRESULT(0x80070020_u32 as i32);
    const LOCK_VIOLATION: HRESULT = HRESULT(0x80070021_u32 as i32);
    [SHARING_VIOLATION, LOCK_VIOLATION, COPYENGINE_E_SHARING_VIOLATION_SRC, COPYENGINE_E_SHARING_VIOLATION_DEST].contains(&hr)
}

/// Plain rename that fails instead of silently replacing an existing target
/// (`std::fs::rename` replaces on Windows).
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    let (a, b) = (crate::wide::long_path(from), crate::wide::long_path(to));
    unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), MOVE_FILE_FLAGS(0)) }.map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

/// `name`, `name (2)`, … (the caller passes the name in the UI language) — returns the created path.
pub fn new_folder(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let p = unique_name(dir, name, "");
    match std::fs::create_dir(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => new_item_by_shell(&p, true)?,
        r => r?,
    }
    Ok(p)
}

pub fn new_text_file(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let p = unique_name(dir, name, ".txt");
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => new_item_by_shell(&p, false)?,
        r => drop(r?),
    }
    Ok(p)
}

/// Makes the folder or empty file `p` with the shell's engine: for a folder only administrators may write to (`Program Files`,
/// `Windows`), where the plain call is refused. The engine asks for the rights in its own window ("Destination Folder Access Denied",
/// which belongs to the app's window: [`DIALOG_OWNER`]), as Explorer does (issue 195: "Trying to create a new folder ... in
/// C:\Program Files (x86) or C:\Program Files doesn't work, nothing happens"). An error when the user says no.
fn new_item_by_shell(p: &Path, folder: bool) -> anyhow::Result<()> {
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    needs_shell(Op::Copy)?;
    let dir = p.parent().ok_or_else(|| anyhow::anyhow!("no parent folder"))?.to_path_buf();
    let name = wide(p.file_name().unwrap_or_default());
    let target = p.to_path_buf();
    engine(Op::Copy, move |life| {
        let op = new_op(FOF_NOCONFIRMMKDIR.0 as u32)?;
        let attrs = if folder { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        unsafe { op.NewItem(&item(&dir)?, attrs.0, PCWSTR(name.as_ptr()), PCWSTR::null(), None)? };
        anyhow::ensure!(perform_tracked(&op, quiet_tracker(), life)?, "making the new item was cancelled");
        anyhow::ensure!(target.exists(), "the new item was not made");
        Ok(())
    })
}

/// A new folder named `name` in a shell folder that has no file-system path, such as a phone connected over MTP (issue 1615: "Cannot
/// create a new folder on a connected phone"). The shell's engine makes it, talking to the device as Explorer does; `item` finds the
/// phone's folder by walking down to it when the shell does not take its name back (issue 221).
pub fn new_folder_in_shell(parsing: &str, name: &str) -> anyhow::Result<bool> {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    needs_shell(Op::Copy)?;
    let dir = PathBuf::from(parsing);
    let name = wide(std::ffi::OsStr::new(name));
    engine(Op::Copy, move |life| {
        let op = new_op(FOF_NOCONFIRMMKDIR.0 as u32)?;
        unsafe { op.NewItem(&item(&dir)?, FILE_ATTRIBUTE_DIRECTORY.0, PCWSTR(name.as_ptr()), PCWSTR::null(), None)? };
        perform_tracked(&op, quiet_tracker(), life)
    })
}

pub fn unique_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}


// ---------------------------------------------------------------------------------------------
// Tracked operations (in-app Status Center): progress callback + cancellation, no shell
// progress window (conflict / elevation dialogs still come from Windows).
// ---------------------------------------------------------------------------------------------

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::E_ABORT;
use windows::Win32::UI::Shell::{FOF_SILENT, IFileOperationProgressSink, IFileOperationProgressSink_Impl, SIGDN_NORMALDISPLAY};
use windows_core::{HRESULT, Ref, implement};

/// Bytes done and bytes in all, for an operation whose engine knows them (our copy engine,
/// the archive code). `on_progress` only carries abstract units, which is enough for a
/// percentage but not for a speed in MB/s; the interface reads this when a progress report
/// arrives. Both stay 0 for the shell's engine and for operations counted in items.
#[derive(Default)]
pub struct ByteProgress {
    done: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
}

impl ByteProgress {
    pub fn set(&self, done: u64, total: u64) {
        // total first: a reader that sees the new `done` never pairs it with an older, smaller total
        self.total.store(total, std::sync::atomic::Ordering::Relaxed);
        self.done.store(done.min(total), std::sync::atomic::Ordering::Relaxed);
    }

    /// `(done, total)`; `total == 0` means the engine does not count bytes.
    pub fn get(&self) -> (u64, u64) {
        let done = self.done.load(std::sync::atomic::Ordering::Relaxed);
        let total = self.total.load(std::sync::atomic::Ordering::Relaxed);
        (done.min(total), total)
    }
}

/// Progress reporting for one operation. `on_progress(total, done, current_item)`;
/// `total`/`done` are the shell's abstract work units (use done/total as a fraction).
pub struct Tracker {
    /// Bytes, when the engine counts them (see [`ByteProgress`]). Shared so the interface can
    /// keep a handle while the worker owns the tracker.
    pub bytes: Arc<ByteProgress>,
    pub on_progress: Box<dyn Fn(u32, u32, Option<String>) + Send + Sync>,
    pub cancel: Arc<AtomicBool>,
    /// (source, result) for every item the shell finished: the new copy/moved location, or the
    /// item's path inside the Recycle Bin for deletes. Used to build undo records.
    pub results: std::sync::Mutex<Vec<(PathBuf, PathBuf)>>,
    /// The work waits while this is set: our engine in its own loops, the shell's engine in its progress sink (`Sink::check`).
    pub paused: Arc<AtomicBool>,
    /// Copy speed limit in bytes per second; 0 = none (our engine only).
    pub limit: std::sync::atomic::AtomicU64,
    /// Check copies after writing them (our engine only); see [`Tracker::set_verify`].
    pub verify: std::sync::atomic::AtomicU8,
    /// Asked (on the worker thread, blocking) what to do with names that already exist at the
    /// destination; `None` cancels the operation. Without it, both are kept.
    #[allow(clippy::type_complexity)]
    pub ask: Option<Box<dyn Fn(&[crate::fastcopy::Conflict]) -> Option<Vec<crate::fastcopy::Resolve>> + Send + Sync>>,
    /// What the shell's engine said for each item it could not do, and the item (with `FOF_NOERRORUI` it says nothing on the screen).
    pub failures: std::sync::Mutex<Vec<(HRESULT, Option<PathBuf>)>>,
    /// Asked (on the worker thread, blocking) about items another program holds, which a delete or a move could not do: the app
    /// shows its own "in use" window (it may close the programs) and answers whether to try them again. Without it, the shell's own
    /// "File In Use" window comes up as before.
    pub in_use: Option<Box<dyn Fn(&[PathBuf], Held) -> bool + Send + Sync>>,
    /// Asked (on the worker thread, blocking) before a copy that does not fit: the destination, the bytes needed and the bytes free.
    /// Without it the copy starts anyway.
    pub no_room: Option<Box<dyn Fn(&Path, u64, u64) -> NoRoom + Send + Sync>>,
    /// Gives the operation's card a new title (from any thread), when the work turns out to be other than it said: a recycle
    /// that Windows does as a permanent delete (issue 1442).
    pub retitle: Option<Box<dyn Fn(String) + Send + Sync>>,
    /// Set for a pass to the Recycle Bin that must stop at an item the bin will not take (`recycle_asking`), and the items it
    /// stopped at.
    pub spare_unrecyclable: AtomicBool,
    pub unrecyclable: std::sync::Mutex<Vec<PathBuf>>,
}

/// A delete or a move whose items another program held were skipped in the app's "in use" window: everything else was done.
#[derive(Debug, Clone)]
pub struct HeldSkipped {
    pub held: Held,
    /// The items left where they were.
    pub left: Vec<PathBuf>,
}

impl std::fmt::Display for HeldSkipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let verb = if self.held == Held::Delete { "deleted" } else { "moved" };
        write!(f, "{} item(s) skipped because another program has them open; the rest was {verb}", self.left.len())
    }
}

impl std::error::Error for HeldSkipped {}

/// What a delete or a move was doing when an item turned out to be held by another program (for the app's "in use" window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Delete,
    Move,
}

/// The answer to [`Tracker::no_room`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoom {
    /// Look at the free space again.
    Retry,
    Anyway,
    Cancel,
}

impl Tracker {
    pub fn set_verify(&self, v: crate::fastcopy::Verify) {
        self.verify.store(v as u8, Ordering::Relaxed);
    }

    pub fn verify_mode(&self) -> crate::fastcopy::Verify {
        match self.verify.load(Ordering::Relaxed) {
            1 => crate::fastcopy::Verify::Quick,
            2 => crate::fastcopy::Verify::Full,
            _ => crate::fastcopy::Verify::Off,
        }
    }

    pub fn new(on_progress: Box<dyn Fn(u32, u32, Option<String>) + Send + Sync>, cancel: Arc<AtomicBool>) -> Self {
        Self {
            bytes: Default::default(),
            on_progress,
            cancel,
            results: Default::default(),
            paused: Default::default(),
            limit: Default::default(),
            verify: Default::default(),
            ask: None,
            failures: Default::default(),
            in_use: None,
            no_room: None,
            retitle: None,
            spare_unrecyclable: AtomicBool::new(false),
            unrecyclable: Default::default(),
        }
    }
}

fn fs_path(item: Ref<IShellItem>) -> Option<PathBuf> {
    item_path(item.as_ref()?)
}

fn item_path(it: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = it.GetDisplayName(windows::Win32::UI::Shell::SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    tracker: Arc<Tracker>,
    last: std::sync::Mutex<(u32, u32)>,
    /// Raised at the engine's first sign of life (see `engine_guard::supervise`).
    life: Arc<Life>,
}

impl Sink {
    fn check(&self) -> windows_core::Result<()> {
        self.life.signal();
        // "Pause": the shell's engine has no pause of its own, but it calls its sink on the thread that does the work, before and
        // after every item and for its progress, so waiting here holds it. WHY (issue 322): the card's Pause button did nothing
        // for the copies this engine makes (to and from network shares and other places that are no plain disk path, and a paste
        // into the items' own folder): the card said "Paused" and the copy went on.
        while self.tracker.paused.load(Ordering::Relaxed) && !self.tracker.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if self.tracker.cancel.load(Ordering::Relaxed) { Err(E_ABORT.into()) } else { Ok(()) }
    }
    fn record(&self, hr: HRESULT, src: Ref<IShellItem>, created: Ref<IShellItem>) {
        if hr.is_err() {
            self.tracker.failures.lock().unwrap().push((hr, fs_path(src)));
            return;
        }
        {
            if let (Some(a), Some(b)) = (fs_path(src), fs_path(created)) {
                self.tracker.results.lock().unwrap().push((a, b));
            }
        }
    }
    fn item(&self, item: Ref<IShellItem>) {
        if let Some(it) = item.as_ref() {
            if let Ok(name) = unsafe { it.GetDisplayName(SIGDN_NORMALDISPLAY) } {
                let s = unsafe { name.to_string().unwrap_or_default() };
                unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const _)) };
                let (t, d) = *self.last.lock().unwrap();
                (self.tracker.on_progress)(t, d, Some(s));
            }
        }
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows_core::Result<()> { self.life.signal(); Ok(()) }
    fn FinishOperations(&self, _hr: HRESULT) -> windows_core::Result<()> { Ok(()) }
    fn PreRenameItem(&self, _f: u32, item: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> { self.item(item); self.check() }
    fn PostRenameItem(&self, _f: u32, i: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, _c: Ref<IShellItem>) -> windows_core::Result<()> {
        if hr.is_err() {
            self.tracker.failures.lock().unwrap().push((hr, fs_path(i)));
        }
        self.check()
    }
    fn PreMoveItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> { self.item(item); self.check() }
    fn PostMoveItem(&self, _f: u32, i: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, c: Ref<IShellItem>) -> windows_core::Result<()> { self.record(hr, i, c); self.check() }
    fn PreCopyItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> { self.item(item); self.check() }
    fn PostCopyItem(&self, _f: u32, i: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, c: Ref<IShellItem>) -> windows_core::Result<()> { self.record(hr, i, c); self.check() }
    fn PreDeleteItem(&self, f: u32, item: Ref<IShellItem>) -> windows_core::Result<()> {
        // an item the bin will not take is not deleted for good here: it is noted and the pass ends (`recycle_asking`). Ends: the
        // whole operation is CANCELLED, and so is every item after it. A plain failure (E_FAIL) let the engine go on and try the same
        // item again, announced as recycled the second time, and delete it for good (measured, issue 3806 on 1.3.2).
        let sparing = self.tracker.spare_unrecyclable.load(Ordering::Relaxed);
        if sparing && (f & WILL_BE_RECYCLED == 0 || !self.tracker.unrecyclable.lock().unwrap().is_empty()) {
            if f & WILL_BE_RECYCLED == 0
                && let Some(p) = item.as_ref().and_then(item_path)
            {
                self.tracker.unrecyclable.lock().unwrap().push(p);
            }
            return Err(windows::Win32::Foundation::ERROR_CANCELLED.to_hresult().into());
        }
        self.item(item);
        self.check()
    }
    fn PostDeleteItem(&self, _f: u32, i: Ref<IShellItem>, hr: HRESULT, c: Ref<IShellItem>) -> windows_core::Result<()> {
        // (a pass that was ended on purpose reports its items as failed: that is not a failure to show)
        if hr.is_err() && self.tracker.spare_unrecyclable.load(Ordering::Relaxed) && !self.tracker.unrecyclable.lock().unwrap().is_empty() {
            return self.check();
        }
        self.record(hr, i, c);
        self.check()
    }
    fn PreNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> { self.check() }
    fn PostNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR, _t: &PCWSTR, _a: u32, _hr: HRESULT, _c: Ref<IShellItem>) -> windows_core::Result<()> { self.check() }
    fn UpdateProgress(&self, total: u32, done: u32) -> windows_core::Result<()> {
        *self.last.lock().unwrap() = (total, done);
        (self.tracker.on_progress)(total, done, None);
        self.check()
    }
    fn ResetTimer(&self) -> windows_core::Result<()> { Ok(()) }
    fn PauseTimer(&self) -> windows_core::Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> windows_core::Result<()> { Ok(()) }
}

/// Performs the operation with the progress sink attached. Ok(true) when everything completed, Ok(false) when the user cancelled part of it.
fn perform_tracked(op: &IFileOperation, tracker: Arc<Tracker>, life: Arc<Life>) -> anyhow::Result<bool> {
    let sink: IFileOperationProgressSink = Sink { tracker: tracker.clone(), last: std::sync::Mutex::new((0, 0)), life }.into();
    let cookie = unsafe { op.Advise(&sink)? };
    let r = (|| -> anyhow::Result<bool> {
        unsafe {
            op.PerformOperations()?;
            Ok(!op.GetAnyOperationsAborted()?.as_bool())
        }
    })();
    unsafe {
        let _ = op.Unadvise(cookie);
    }
    if tracker.cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }
    r
}

/// A folder was asked to go into itself or into one of its own subfolders. Refused before anything is touched (issue 3283: an endless
/// copy loop): the walk of such a copy meets what it has just written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntoOwnFolder {
    pub folder: PathBuf,
}

impl std::fmt::Display for IntoOwnFolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The destination folder is a subfolder of the source folder ({}). Nothing was changed.", self.folder.display())
    }
}

impl std::error::Error for IntoOwnFolder {}

/// `p` as Windows reads it, for comparing: no `\\?\` or `\\?\UNC\` prefix, one kind of separator, no trailing separator, lower case.
fn plain_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
    };
    s.trim_end_matches('\\').to_lowercase()
}

/// `inner` is `outer` or lies inside it, by name alone (no disk): the prefix has to end at a separator, so `C:\ab` is not in `C:\a`.
pub fn name_inside(inner: &Path, outer: &Path) -> bool {
    let (i, o) = (plain_key(inner), plain_key(outer));
    i == o || i.strip_prefix(&o).is_some_and(|rest| rest.starts_with('\\'))
}

/// `p` with every link, junction, `subst` drive, 8.3 name, `..` and case settled by the disk: the real path of the longest part that
/// exists, with the rest (a folder not made yet) put behind it.
fn resolved(p: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            return tail.iter().rev().fold(real, |acc, n| acc.join(n));
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent().map(|d| d.to_path_buf())) {
            (Some(n), Some(d)) if !d.as_os_str().is_empty() => {
                tail.push(n);
                cur = d;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Whether `dest_dir` is `src` or inside it, by its name as given and by the real folders both name.
pub fn lands_inside(dest_dir: &Path, src: &Path) -> bool {
    if name_inside(dest_dir, src) {
        return true;
    }
    // a link or junction at the destination (or `subst`, a mapped drive against its share, an 8.3 name) leading back into the source
    match std::fs::symlink_metadata(src) {
        Ok(m) if m.is_dir() && !crate::fastcopy::is_reparse(&m) => name_inside(&resolved(dest_dir), &resolved(src)),
        _ => false,
    }
}

/// The refusal for a copy or move of folders into themselves, before the first byte of either engine.
pub fn refuse_into_own_folder(sources: &[PathBuf], dest_dir: &Path) -> anyhow::Result<()> {
    for s in sources {
        let is_dir = std::fs::symlink_metadata(s).map(|m| m.is_dir()).unwrap_or(false);
        if is_dir && lands_inside(dest_dir, s) {
            return Err(IntoOwnFolder { folder: s.clone() }.into());
        }
    }
    Ok(())
}

/// `transfer` with in-app progress (no shell progress window).
pub fn transfer_tracked(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    refuse_into_own_folder(sources, dest_dir)?;
    let same_dir = sources.iter().all(|s| s.parent() == Some(dest_dir));
    if kind == Transfer::Move && same_dir {
        return Ok(true);
    }
    let mut flags = FOF_ALLOWUNDO.0 as u32 | FOF_NOCONFIRMMKDIR.0 as u32 | FOFX_ADDUNDORECORD.0 | FOF_SILENT.0 as u32;
    if same_dir {
        flags |= FOF_RENAMEONCOLLISION.0 as u32;
    }
    transfer_through_engine(kind, sources, dest_dir, flags, tracker)
}

/// `delete` with in-app progress. The app asks its own question before a permanent delete (Settings › "Confirm before deleting"),
/// so Windows' "Are you sure?" is answered here: the user saw both, ours and then Windows' (issue 1498, after 1.1.6 had answered it
/// only in the pass for items that need administrator rights).
pub fn delete_tracked(paths: &[PathBuf], permanent: bool, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    let mut flags = if permanent { FOF_NOCONFIRMATION.0 as u32 } else { recycle_flags() };
    flags |= FOF_SILENT.0 as u32;
    delete_through_engine(paths, permanent, flags, tracker)
}

/// For tests against the real shell engine: which windows it opens while it works (issues 1123, 870).
#[cfg(test)]
pub(crate) mod probe {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    unsafe extern "system" fn ev(_: HWINEVENTHOOK, e: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
        if obj != 0 || h.0.is_null() {
            return;
        }
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(h, &mut buf) };
        SEEN.lock().unwrap().push(format!("{e:#x} {}", String::from_utf16_lossy(&buf[..n as usize])));
    }

    unsafe extern "system" fn owner_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    /// Runs `job` on a thread of its own with a window of ours as the engine's owner ([`super::set_dialog_owner`]), and gives back
    /// its result and every window this process created or showed meanwhile, plus each change of the foreground window ("0x3 ...").
    pub(crate) fn engine_windows_during<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> (T, Vec<String>) {
        SEEN.lock().unwrap().clear();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let class = w!("rf.test.engine.owner");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(owner_proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() });
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, None, None, Some(hinst.into()), None).unwrap();
            super::set_dialog_owner(hwnd.0 as isize);
            let pid = std::process::id();
            let h1 = SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, None, Some(ev), pid, 0, WINEVENT_OUTOFCONTEXT);
            let h2 = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(ev), 0, 0, WINEVENT_OUTOFCONTEXT);
            let worker = std::thread::spawn(job);
            let mut msg = MSG::default();
            while !worker.is_finished() {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let r = worker.join().unwrap();
            let _ = UnhookWinEvent(h1);
            let _ = UnhookWinEvent(h2);
            super::set_dialog_owner(0);
            let _ = DestroyWindow(hwnd);
            let seen = SEEN.lock().unwrap().clone();
            eprintln!("windows: {seen:?}");
            (r, seen)
        }
    }

    /// Whether a window of this class was created or shown, or took the foreground ([`engine_windows_during`]'s events).
    pub(crate) fn opened(seen: &[String], class: &str) -> bool {
        seen.iter().any(|s| ["0x8000 ", "0x8002 ", "0x3 "].iter().any(|e| *s == format!("{e}{class}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_core::HRESULT;

    /// Issue 3283: a folder into itself or below itself is told by its name in every spelling Windows reads the same.
    #[test]
    fn a_folder_inside_itself_is_known_by_name() {
        let p = Path::new;
        assert!(name_inside(p(r"C:\a"), p(r"C:\a")), "the same folder");
        assert!(name_inside(p(r"C:\a\b\c"), p(r"C:\a")), "a child");
        assert!(!name_inside(p(r"C:\ab"), p(r"C:\a")), "a sibling whose name starts the same");
        assert!(!name_inside(p(r"C:\a"), p(r"C:\a\b")), "the parent is not inside");
        assert!(name_inside(p(r"c:\A\b"), p(r"C:\a")), "another case");
        assert!(name_inside(p(r"C:\a\b"), p(r"C:\a\")), "a trailing separator on the source");
        assert!(name_inside(p(r"C:\a\b\"), p(r"C:\a")), "a trailing separator on the destination");
        assert!(name_inside(p("C:/a/b"), p(r"C:\a")), "forward slashes");
        assert!(name_inside(p(r"\\?\C:\a\b"), p(r"C:\a")), "a long-path prefix on the destination");
        assert!(name_inside(p(r"C:\a\b"), p(r"\\?\C:\a")), "a long-path prefix on the source");
        assert!(name_inside(p(r"\\?\UNC\nas\share\a\b"), p(r"\\NAS\share\a")), "a share in its long-path spelling");
        assert!(!name_inside(p(r"D:\a\b"), p(r"C:\a")), "another drive");
    }

    /// Issue 3283: what names alone cannot see (`..`, a junction back into the source, a destination not made yet) is settled by the
    /// disk, and both engines refuse before they touch anything.
    #[test]
    fn a_folder_into_itself_is_refused_before_anything_is_made() {
        let base = std::env::temp_dir().join(format!("rf-intoself-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("a").join("sub")).unwrap();
        std::fs::create_dir_all(base.join("other")).unwrap();
        std::fs::write(base.join("a").join("f.txt"), "x").unwrap();
        let a = base.join("a");
        // `..` in the destination, and a destination that does not exist yet
        assert!(lands_inside(&a.join("sub").join("..").join("sub"), &a));
        assert!(lands_inside(&a.join("sub").join("new").join("deeper"), &a));
        assert!(!lands_inside(&base.join("other"), &a));
        assert!(!lands_inside(&base, &a), "the parent folder is where a copy of it is made beside it");
        // a junction in another folder that leads into the source
        let link = base.join("other").join("jump");
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(a.join("sub")).output().map(|o| o.status.success()).unwrap_or(false);
        if made {
            assert!(lands_inside(&link, &a), "through a junction");
            assert!(lands_inside(&link.join("x"), &a), "below a junction");
        }
        let err = refuse_into_own_folder(&[a.clone()], &a.join("sub")).unwrap_err();
        assert!(err.downcast_ref::<IntoOwnFolder>().is_some());
        // a file is not a folder: it can be copied to any folder, its own included
        assert!(refuse_into_own_folder(&[a.join("f.txt")], &a).is_ok());
        assert!(refuse_into_own_folder(&[a.clone()], &base.join("other")).is_ok());
        // the engines say no with nothing written
        let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(std::sync::atomic::AtomicBool::new(false))));
        let r = transfer_tracked(Transfer::Copy, &[a.clone()], &a.join("sub"), t.clone());
        assert!(r.unwrap_err().downcast_ref::<IntoOwnFolder>().is_some());
        let r = crate::fastcopy::transfer(Transfer::Copy, &[a.clone()], &a.join("sub").join("new"), t);
        assert!(r.unwrap_err().downcast_ref::<IntoOwnFolder>().is_some());
        assert!(!a.join("sub").join("new").exists() && !a.join("sub").join("a").exists());
        if made {
            let _ = std::process::Command::new("cmd").args(["/C", "rmdir"]).arg(&link).output();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Issue 3622: a quiet pass the engine aborted over an item that needs administrator rights (or one in use) is not final: the
    /// pass with the administrator question follows. A decline stays final, and so does an abort for any other reason.
    #[test]
    fn an_abort_over_missing_rights_is_tried_again_with_the_question() {
        let denied_src = HRESULT(0x80270021_u32 as i32);
        assert!(!final_after_quiet(true, &[denied_src]), "a file in Program Files: as measured in the quiet pass");
        assert!(!final_after_quiet(true, &[HRESULT(0x80070005_u32 as i32)]));
        assert!(!final_after_quiet(true, &[HRESULT(0x80070020_u32 as i32)]), "held by another program: the in-use question");
        assert!(!final_after_quiet(false, &[denied_src]));
        assert!(final_after_quiet(true, &[COPYENGINE_E_USER_CANCELLED]), "issue 2832: No to the engine's question");
        assert!(final_after_quiet(true, &[COPYENGINE_E_USER_CANCELLED, denied_src]), "a decline wins");
        assert!(final_after_quiet(false, &[ERROR_CANCELLED.to_hresult()]));
        assert!(final_after_quiet(true, &[HRESULT(0x80004005_u32 as i32)]), "aborted for a reason no second pass cures");
        assert!(!final_after_quiet(false, &[HRESULT(0x80004005_u32 as i32)]));
    }

    /// Issue 2832: the engine's "permanently delete?" answered "No" must be known from a failure worth retrying (an item another
    /// program holds, one that needs administrator rights), or the retry deleted the file for good.
    #[test]
    fn a_decline_is_known_from_other_failures() {
        assert!(declined(ERROR_CANCELLED.to_hresult()));
        assert!(declined(COPYENGINE_E_USER_CANCELLED));
        assert!(!declined(HRESULT(0x80070020_u32 as i32))); // a sharing violation: another program has the item
        assert!(!declined(HRESULT(0x80070005_u32 as i32))); // access denied: the elevation prompt is for it
    }

    #[test]
    fn a_recycle_delete_asks_no_second_question() {
        // issue 2875: the confirmation Explorer asks for must stay answered here
        assert_ne!(recycle_flags() & FOF_NOCONFIRMATION.0 as u32, 0);
        assert_ne!(recycle_flags() & FOF_ALLOWUNDO.0 as u32, 0);
    }

    #[test]
    fn unique() {
        // the shell's engine never finishes without a shell window (seen without Explorer): say so and return, so the suite ends
        if guard::not_run_without_shell("fileops::tests::unique") {
            return;
        }
        let d = std::env::temp_dir().join(format!("rf-uniq-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = new_folder(&d, "Yeni klasör").unwrap();
        let b = new_folder(&d, "Yeni klasör").unwrap();
        assert!(a.ends_with("Yeni klasör"));
        assert!(b.ends_with("Yeni klasör (2)"));
        let f = new_text_file(&d, "Yeni Metin Belgesi").unwrap();
        assert!(rename(&f, "x.txt").unwrap());
        assert!(d.join("x.txt").exists());
        assert!(transfer(Transfer::Copy, &[d.join("x.txt")], &d).unwrap());
        let n = std::fs::read_dir(&d).unwrap().count();
        assert_eq!(n, 4); // 2 folders, x.txt, x - Kopya.txt
        // tracked copy reports progress
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let c2 = calls.clone();
        let t = Arc::new(Tracker::new(
            Box::new(move |_, _, _| {
                c2.fetch_add(1, Ordering::Relaxed);
            }),
            Arc::new(AtomicBool::new(false)),
        ));
        std::fs::create_dir_all(d.join("dst")).unwrap();
        assert!(transfer_tracked(Transfer::Copy, &[d.join("x.txt")], &d.join("dst"), t.clone()).unwrap());
        assert!(d.join("dst").join("x.txt").exists());
        assert!(calls.load(Ordering::Relaxed) > 0);
        let res = t.results.lock().unwrap().clone();
        assert_eq!(res.len(), 1);
        assert!(res[0].1.ends_with("dst\\x.txt"), "{res:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-noshell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A file called `nul` (made by its `\\?\` name) was listed and could not be deleted: its plain path means the NUL device.
    #[test]
    fn a_file_named_like_a_device_is_deleted_for_good() {
        let d = scratch("device-name");
        let nul = d.join("nul");
        let verbatim = PathBuf::from(format!(r"\\?\{}", nul.display()));
        std::fs::write(&verbatim, b"x").unwrap();
        std::fs::write(d.join("nulx.txt"), b"x").unwrap();
        assert!(device_named(&nul));
        assert!(!device_named(&d.join("nulx.txt")) && !device_named(&d) && !device_named(&verbatim));
        assert!(!device_named(Path::new(r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\nul")));
        assert!(std::fs::remove_file(&nul).is_err() && verbatim.exists(), "a plain delete does not reach it");
        assert!(delete_tracked(std::slice::from_ref(&nul), true, quiet_tracker()).unwrap());
        assert!(!verbatim.exists());
        assert!(d.join("nulx.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_paused_copy_of_the_shells_engine_waits_until_it_is_resumed() {
        if guard::not_run_without_shell("fileops::tests::a_paused_copy_of_the_shells_engine_waits_until_it_is_resumed") {
            return;
        }
        let d = scratch("pause");
        std::fs::write(d.join("a.txt"), b"x").unwrap();
        std::fs::create_dir_all(d.join("dst")).unwrap();
        let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        t.paused.store(true, Ordering::Relaxed);
        let (t2, d2) = (t.clone(), d.clone());
        let work = std::thread::spawn(move || transfer_tracked(Transfer::Copy, &[d2.join("a.txt")], &d2.join("dst"), t2));
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!d.join("dst").join("a.txt").exists(), "nothing is copied while paused");
        assert!(!work.is_finished(), "the copy waits");
        t.paused.store(false, Ordering::Relaxed);
        assert!(work.join().unwrap().unwrap());
        assert!(d.join("dst").join("a.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// By hand only (it writes 3 GB, three times over): `cargo test -p rf-win --lib in_the_middle_of_one_big_file -- --ignored --nocapture`.
    /// The case of issue 322: one big file pasted into its own folder, paused part way.
    #[test]
    #[ignore]
    fn a_pause_holds_the_shells_engine_in_the_middle_of_one_big_file() {
        use std::io::Write;
        use std::time::{Duration, Instant};
        let d = scratch("pause-big");
        let big = d.join("big.bin");
        {
            let mut f = std::fs::File::create(&big).unwrap();
            let block = vec![0x5Au8; 8 << 20];
            for _ in 0..384 {
                f.write_all(&block).unwrap();
            }
        }
        // how long the whole copy takes when nothing holds it
        let plain = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        let t0 = Instant::now();
        assert!(transfer_tracked(Transfer::Copy, std::slice::from_ref(&big), &d, plain).unwrap());
        let whole = t0.elapsed();
        // the same copy, paused at its first progress report
        let started = Arc::new(AtomicBool::new(false));
        let last = Arc::new(std::sync::Mutex::new((0u32, 0u32)));
        let (s2, l2) = (started.clone(), last.clone());
        let t = Arc::new(Tracker::new(
            Box::new(move |total, done, _| {
                *l2.lock().unwrap() = (total, done);
                if done > 0 && done < total {
                    s2.store(true, Ordering::Relaxed);
                }
            }),
            Arc::new(AtomicBool::new(false)),
        ));
        let (t2, d2, b2) = (t.clone(), d.clone(), big.clone());
        let work = std::thread::spawn(move || transfer_tracked(Transfer::Copy, std::slice::from_ref(&b2), &d2, t2));
        while !started.load(Ordering::Relaxed) {
            assert!(!work.is_finished(), "the copy ended before it reported any progress");
            std::thread::sleep(Duration::from_millis(2));
        }
        t.paused.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(500));
        let at_pause = *last.lock().unwrap();
        std::thread::sleep(Duration::from_secs(6));
        let after = *last.lock().unwrap();
        let held = !work.is_finished();
        let r0 = Instant::now();
        t.paused.store(false, Ordering::Relaxed);
        assert!(work.join().unwrap().unwrap());
        let rest = r0.elapsed();
        println!("whole {whole:?}, paused at {at_pause:?}, after 6 s {after:?}, held {held}, rest after resume {rest:?}");
        let _ = std::fs::remove_dir_all(&d);
        assert!(held, "the copy finished while it was paused");
        assert_eq!(at_pause, after, "progress moved while paused");
        // had the engine gone on copying behind the held call, nothing would be left to do after the resume
        let part = at_pause.1 as f64 / at_pause.0.max(1) as f64;
        assert!(rest.as_secs_f64() > whole.as_secs_f64() * (1.0 - part) * 0.3, "the rest took {rest:?} of a {whole:?} copy paused at {part:.2}");
    }

    #[test]
    fn without_a_shell_a_rename_is_a_plain_rename_that_does_not_replace() {
        let d = scratch("rename");
        std::fs::write(d.join("a.txt"), b"a").unwrap();
        std::fs::write(d.join("b.txt"), b"b").unwrap();
        guard::with_no_shell(|| {
            assert!(rename(&d.join("a.txt"), "c.txt").unwrap());
            assert!(!d.join("a.txt").exists() && d.join("c.txt").exists());
            // an existing target is an error and nothing is replaced
            assert!(rename(&d.join("c.txt"), "b.txt").is_err());
            assert_eq!(std::fs::read(d.join("b.txt")).unwrap(), b"b");
            assert!(d.join("c.txt").exists());
        });
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_a_shell_the_recycle_bin_and_the_shells_copy_are_refused_and_nothing_is_touched() {
        let d = scratch("refuse");
        let f = d.join("keep.txt");
        std::fs::write(&f, b"x").unwrap();
        std::fs::create_dir_all(d.join("dst")).unwrap();
        guard::with_no_shell(|| {
            let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
            let e = delete_tracked(std::slice::from_ref(&f), false, t.clone()).expect_err("the bin needs the shell");
            assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::RecycleDelete), "{e:#}");
            let e = delete(std::slice::from_ref(&f), false).expect_err("same, untracked");
            assert!(e.downcast_ref::<NoShellEngine>().is_some());
            let e = transfer_tracked(Transfer::Copy, std::slice::from_ref(&f), &d.join("dst"), t.clone()).expect_err("the engine copy needs the shell");
            assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::Copy));
            let e = transfer(Transfer::Move, std::slice::from_ref(&f), &d.join("dst")).expect_err("and so does a move");
            assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::Move));
            let e = shell_copy(std::slice::from_ref(&f), &d.join("dst"), 0).expect_err("and the plain shell copy");
            assert!(e.downcast_ref::<NoShellEngine>().is_some());
        });
        assert!(f.exists(), "a refused operation leaves the file where it is");
        assert!(std::fs::read_dir(d.join("dst")).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_a_shell_a_permanent_delete_is_our_own_and_a_missing_item_is_done() {
        let d = scratch("permanent");
        std::fs::create_dir_all(d.join("tree/sub")).unwrap();
        std::fs::write(d.join("tree/sub/f.txt"), b"1").unwrap();
        std::fs::write(d.join("lone.txt"), b"2").unwrap();
        let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        guard::with_no_shell(|| {
            let gone = d.join("never-existed.txt");
            assert!(delete_tracked(&[d.join("tree"), d.join("lone.txt"), gone], true, t.clone()).unwrap());
        });
        assert!(!d.join("tree").exists() && !d.join("lone.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 3622: what the QUIET pass of a delete (error windows off, no elevation flag: nothing is asked, no UAC) reports for an
    /// item the user may not delete. The item is a temp file with a deny rule for Delete, the nearest thing to a file in Program
    /// Files that needs no administrator rights to set up. A look:
    /// `cargo test -p rf-win --lib fileops::tests::denied_delete_quiet_look -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn denied_delete_quiet_look() {
        let dir = std::env::temp_dir().join(format!("rf-3622-look-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("kept.txt");
        std::fs::write(&file, "x").unwrap();
        let me = std::env::var("USERNAME").unwrap();
        let icacls = |args: &[&str]| std::process::Command::new("icacls").args(args).output().map(|o| o.status.success()).unwrap_or(false);
        assert!(icacls(&[file.to_str().unwrap(), "/deny", &format!("{me}:(DE)")]));
        assert!(icacls(&[dir.to_str().unwrap(), "/deny", &format!("{me}:(DC)")]));
        for (name, flags) in [("permanent", FOF_NOCONFIRMATION.0 as u32), ("recycle", recycle_flags())] {
            let tracker = quiet_tracker();
            let (t, f) = (tracker.clone(), file.clone());
            let r = engine(Op::PermanentDelete, move |life| {
                let op = new_op(flags | FOF_NOERRORUI.0 as u32)?;
                unsafe { op.DeleteItem(&item(&f)?, None)? };
                perform_tracked(&op, t, life)
            });
            let failures: Vec<String> = tracker.failures.lock().unwrap().iter().map(|(h, _)| format!("{:#010x}", h.0 as u32)).collect();
            println!("{name}: result {r:?}, failures {failures:?}, declined {:?}, still there {}", tracker.failures.lock().unwrap().iter().map(|(h, _)| declined(*h)).collect::<Vec<_>>(), file.exists());
        }
        let _ = icacls(&[dir.to_str().unwrap(), "/remove:d", &me]);
        let _ = icacls(&[file.to_str().unwrap(), "/remove:d", &me]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue 3806, with an engine made up for the test that behaves as the real one was measured to: a pass that holds ANY item
    /// the bin does not take is refused whole and touches nothing. Everything else must end up recycled, the two must be set aside,
    /// and nothing may be deleted for good.
    #[test]
    fn what_the_bin_does_not_take_is_set_aside_and_the_rest_is_recycled() {
        use std::cell::RefCell;
        use std::collections::HashSet;
        let p = |s: &str| PathBuf::from(s);
        let asked: Vec<PathBuf> = [r"C:\a\1.txt", r"C:\a\2.txt", r"C:\a\huge.img", r"\\nas\share\x.txt", r"C:\a\3.txt", r"C:\a\4.txt", r"C:\a\5.txt"].iter().map(|s| p(s)).collect();
        let on_disk: RefCell<HashSet<PathBuf>> = RefCell::new(asked.iter().cloned().collect());
        let no_bin = |q: &Path| q.to_string_lossy().starts_with(r"\\");
        let too_big = |q: &Path| q.to_string_lossy().ends_with("huge.img");
        let passes = RefCell::new(0);
        let mut spared = Vec::new();
        let done = recycle_what_fits(
            &asked,
            &mut |items: &[PathBuf]| {
                *passes.borrow_mut() += 1;
                if items.iter().any(|q| no_bin(q) || too_big(q)) {
                    return Ok(Pass::Refused);
                }
                for q in items {
                    on_disk.borrow_mut().remove(q);
                }
                Ok(Pass::Done(true))
            },
            &no_bin,
            &|q: &Path| on_disk.borrow().contains(q),
            &mut spared,
        );
        assert!(matches!(done, Ok(true)));
        spared.sort();
        assert_eq!(spared, [p(r"\\nas\share\x.txt"), p(r"C:\a\huge.img")]);
        // only the two are still where they were: the other five went to the bin
        let mut left: Vec<PathBuf> = on_disk.borrow().iter().cloned().collect();
        left.sort();
        assert_eq!(left, spared);
        assert!(*passes.borrow() <= 8, "{} passes for seven items", passes.borrow());

        // nothing refused: one pass, nothing set aside
        let mut none = Vec::new();
        let mut n = 0;
        let ok = recycle_what_fits(&asked[..2], &mut |_: &[PathBuf]| { n += 1; Ok(Pass::Done(true)) }, &no_bin, &|_: &Path| true, &mut none);
        assert!(matches!(ok, Ok(true)) && none.is_empty() && n == 1);

        // a pass that was cancelled ends the work: the other half is not started
        let mut cancelled = Vec::new();
        let mut tries = Vec::new();
        let ok = recycle_what_fits(
            &asked[..3],
            &mut |items: &[PathBuf]| {
                tries.push(items.len());
                Ok(if items.len() == 3 { Pass::Refused } else { Pass::Done(false) })
            },
            &no_bin,
            &|_: &Path| true,
            &mut cancelled,
        );
        assert!(matches!(ok, Ok(false)));
        assert_eq!(tries, [3, 1], "the second half must not run after a cancelled first");

        // nothing fits (every item was set aside as too large by the caller): no pass runs at all, because a pass over
        // zero items is an engine error (E_UNEXPECTED), and the caller's ask about the spared items must still happen
        let mut spare_all = Vec::new();
        let mut ran = 0;
        let ok = recycle_what_fits(&[], &mut |_: &[PathBuf]| { ran += 1; Ok(Pass::Done(true)) }, &no_bin, &|_: &Path| true, &mut spare_all);
        assert!(matches!(ok, Ok(true)) && ran == 0, "an empty pass must not run");
    }

    /// Issue 3806: what a delete "to the Recycle Bin" does with an item that cannot go there. Three files are deleted in one go: two
    /// plain ones and, between them, one reached through `\\localhost\C$`, a network path, which has no bin. The plain ones must
    /// be recycled; for the other Windows must ASK (the watcher closes its question, which is "no") and the file must stay. Before
    /// the fix it was gone for good without a question. A look:
    /// `cargo test -p rf-win --lib fileops::tests::nuke_warning_look -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn nuke_warning_look() {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
        let local = std::env::temp_dir().join(format!("rf-3806-look-{}", std::process::id()));
        std::fs::create_dir_all(&local).unwrap();
        // C:\Users\... as \\localhost\C$\Users\...
        let as_unc = |p: &Path| {
            let s = p.to_string_lossy();
            PathBuf::from(format!(r"\\localhost\{}$\{}", &s[..1], &s[3..]))
        };
        let files: Vec<PathBuf> = ["first.txt", "no-bin.txt", "last.txt"].iter().map(|n| local.join(n)).collect();
        for f in &files {
            std::fs::write(f, "x").unwrap();
        }
        let asked = Arc::new(AtomicBool::new(false));
        let (stop, saw) = (Arc::new(AtomicBool::new(false)), asked.clone());
        let stopper = stop.clone();
        let watcher = std::thread::spawn(move || {
            let me = std::process::id();
            while !stopper.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(150));
                unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::core::BOOL {
                    let v = unsafe { &mut *(l.0 as *mut (u32, Vec<isize>)) };
                    let mut pid = 0;
                    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                    if pid == v.0 && unsafe { IsWindowVisible(h) }.as_bool() {
                        v.1.push(h.0 as isize);
                    }
                    true.into()
                }
                let mut st: (u32, Vec<isize>) = (me, Vec::new());
                unsafe {
                    let _ = EnumWindows(Some(each), LPARAM(&mut st as *mut _ as isize));
                }
                for h in st.1 {
                    let hw = HWND(h as *mut _);
                    let (mut c, mut t) = ([0u16; 64], [0u16; 128]);
                    let n = unsafe { GetClassNameW(hw, &mut c) } as usize;
                    let m = unsafe { GetWindowTextW(hw, &mut t) } as usize;
                    println!("  window class={} title={:?}", String::from_utf16_lossy(&c[..n]), String::from_utf16_lossy(&t[..m]));
                    saw.store(true, Ordering::Relaxed);
                    let _ = unsafe { PostMessageW(Some(hw), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
        });
        // (RF_3806_APP=1: with the app's "in use" answer set, so the delete takes the quiet pass first, as it does in the app)
        let tracker = if std::env::var("RF_3806_APP").is_ok() {
            let mut t = Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)));
            t.in_use = Some(Box::new(|_, _| false));
            Arc::new(t)
        } else {
            quiet_tracker()
        };
        // (RF_3806_BIG=<GB>: the middle item is a local file too large for the bin instead, the case of the report: made SPARSE, so it
        // takes no room on the disk however large it says it is)
        let big = std::env::var("RF_3806_BIG").ok().and_then(|g| g.parse::<u64>().ok());
        if let Some(gb) = big {
            let ok = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(&files[1]).status().is_ok_and(|s| s.success());
            assert!(ok, "fsutil could not make the file sparse");
            std::fs::OpenOptions::new().write(true).open(&files[1]).unwrap().set_len(gb << 30).unwrap();
            println!("  no-bin.txt is now a sparse file of {gb} GB");
        }
        let middle = if big.is_some() { files[1].clone() } else { as_unc(&files[1]) };
        let asked_for = vec![files[0].clone(), middle, files[2].clone()];
        let r = delete_tracked(&asked_for, false, tracker.clone());
        stop.store(true, Ordering::Relaxed);
        watcher.join().unwrap();
        let in_bin = tracker.results.lock().unwrap().clone();
        let failures: Vec<String> = tracker.failures.lock().unwrap().iter().map(|(h, _)| format!("{:#010x}", h.0 as u32)).collect();
        println!("result {r:?}, Windows asked: {}, failures {failures:?}", asked.load(Ordering::Relaxed));
        for f in &files {
            println!("  {}: still there {}", f.file_name().unwrap().to_string_lossy(), f.exists());
        }
        println!("  recycled: {}", in_bin.len());
        // (the test's own files leave the bin again: the `$R` item and its `$I` record)
        for (_, bin) in &in_bin {
            let _ = std::fs::remove_file(bin);
            if let Some(name) = bin.file_name().and_then(|n| n.to_str()) {
                let _ = std::fs::remove_file(bin.with_file_name(name.replacen("$R", "$I", 1)));
            }
        }
        let _ = std::fs::remove_dir_all(&local);
    }

    /// Issue 187: what the shell's engine shows when a copy into a protected folder needs administrator rights, and whether that
    /// window can be seen (visible, in front). Every window it opens is CANCELLED (WM_CLOSE) after a look: nothing is written, no
    /// elevation is asked. A look: `cargo test -p rf-win --lib fileops::tests::protected_copy_look -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn protected_copy_look() {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
            PostMessageW, WM_CLOSE,
        };
        let src = std::env::temp_dir().join("rf-187-look.txt");
        std::fs::write(&src, "x").unwrap();
        let dest = PathBuf::from(r"C:\Program Files (x86)");
        let watcher = std::thread::spawn(|| {
            let me = std::process::id();
            let mut seen = std::collections::HashSet::new();
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let mut found: Vec<isize> = Vec::new();
                unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::core::BOOL {
                    let v = unsafe { &mut *(l.0 as *mut (u32, Vec<isize>)) };
                    let mut pid = 0;
                    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                    if pid == v.0 && unsafe { IsWindowVisible(h) }.as_bool() {
                        v.1.push(h.0 as isize);
                    }
                    true.into()
                }
                let mut st: (u32, Vec<isize>) = (me, Vec::new());
                unsafe {
                    let _ = EnumWindows(Some(each), LPARAM(&mut st as *mut _ as isize));
                }
                found.extend(st.1);
                for h in found {
                    let hw = HWND(h as *mut _);
                    if seen.insert(h) {
                        let mut c = [0u16; 64];
                        let mut t = [0u16; 128];
                        let n = unsafe { GetClassNameW(hw, &mut c) } as usize;
                        let m = unsafe { GetWindowTextW(hw, &mut t) } as usize;
                        let owner = unsafe { GetWindow(hw, GW_OWNER) }.map(|o| o.0 as isize).unwrap_or(0);
                        let front = unsafe { GetForegroundWindow() }.0 as isize == h;
                        println!("window {h:#x} class={} title={:?} owner={owner:#x} in_front={front}", String::from_utf16_lossy(&c[..n]), String::from_utf16_lossy(&t[..m]));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    let _ = unsafe { PostMessageW(Some(hw), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
        });
        // an owner of our own, as the app's window is (`RF_187_OWNER=1`): a plain window, not shown in front of anything
        if std::env::var("RF_187_OWNER").is_ok() {
            use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};
            // (on a thread that pumps its messages, as the app's window thread does: the dialog talks to its owner)
            let (tx, rx) = std::sync::mpsc::channel::<isize>();
            std::thread::spawn(move || {
                use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG};
                let owner = unsafe {
                    CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("rf-187 owner"), WS_OVERLAPPEDWINDOW, 0, 0, 200, 100, None, None, None, None)
                }
                .unwrap();
                let _ = tx.send(owner.0 as isize);
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
            });
            let owner = rx.recv().unwrap();
            println!("owner window {owner:#x}");
            set_dialog_owner(owner);
        }
        if std::env::var("RF_195_NEW_FOLDER").is_ok() {
            // issue 195: a new folder there (the plain call is refused, the engine asks; the watcher cancels its question)
            let r = new_folder(&dest, "rf-195-look");
            println!("new folder: {r:?}; made: {}", dest.join("rf-195-look").exists());
        } else {
            let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
            let r = transfer_tracked(Transfer::Copy, &[src.clone()], &dest, t);
            println!("result: {r:?}; written: {}", dest.join("rf-187-look.txt").exists());
        }
        watcher.join().unwrap();
        let _ = std::fs::remove_file(&src);
    }

    /// Issue 1123: a rename opens no window of the shell's engine. Its progress window ("OperationStatusWindow") came up for every
    /// rename, owned by our window, and took the foreground: rustyfiles lost the keyboard for a moment, which closed the next item's
    /// rename box after Tab and dropped the second Enter of "rename, then open".
    #[test]
    #[ignore = "uses the real shell engine"]
    fn rename_opens_no_progress_window() {
        let d = std::env::temp_dir().join(format!("rf-1123-{}", std::process::id()));
        std::fs::create_dir_all(d.join("aaa")).unwrap();
        let p = d.join("aaa");
        let (r, seen) = super::probe::engine_windows_during(move || rename(&p, "aaa2").map_err(|e| e.to_string()));
        let renamed = d.join("aaa2").exists();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(r, Ok(true));
        assert!(renamed);
        assert!(!super::probe::opened(&seen, "OperationStatusWindow"), "the engine showed its progress window: {seen:?}");
    }
}
