//! X11 (through `x11rb`, the pure Rust connection, as `arboard` has it): who owns the clipboard, since when, and the targets
//! it offers, each asked of the owner by a selection request to a window of our own. A request is answered by the owner
//! in a few milliseconds or not at all, so it is waited for [`WAIT`] at the most. Every call is a safe function of the crate.
//!
//! The change number is the time the owner took the clipboard at (the `TIMESTAMP` target) with the owner's window: a new
//! copy is a new time. An owner that does not answer `TIMESTAMP` (or answers anything but a time that is not 0) gives no
//! number, and the app hashes what it reads instead (see `watch.rs`); it is not asked again while it stays the owner. A
//! picture cannot be found by hashing on X11, so what such an owner copies as a picture is not synced.
//! Its text is hashed here, not by the library (which reads a text whole, whatever its size): [`Reader::text_key`] asks the
//! targets the library asks, in its order (`UTF8_STRING`, the `text/plain` forms, `STRING` as Latin-1, `TEXT`), for at most
//! the cap of the sync and a word more, and a text that the owner gives in pieces (`INCR`) is not read at all (nor is the
//! transfer started: the property of such an answer is left undeleted, and the window that it is on is replaced by a new one, so
//! the owner's later writes go nowhere; an answer of another type than was asked for is not text either). An owner that does not answer in time is not asked the
//! same again for a few seconds (for its marks, which are then not known, and for its text).
//!
//! An answer is taken only as the answer to the request that was just made: the events that came before it are dropped,
//! a notice for another target, property, window or selection is not it (and the wait goes on), each request has a property
//! of its own (taken in turn from a few, see `names::next_slot`: an answer that comes late, after its request was given up
//! on, is put in the property of that request, and is not taken for the answer to the next one for the same target), and
//! the owner is asked for again after the answer: one that changed meanwhile made an answer that is not about the clipboard
//! that is there now. A list of targets that is not whole (more of it is left) or not a list of atoms is not known to hold
//! no mark. (A refusal that comes late carries no property, so it cannot be told from the refusal of the next request: it is
//! taken as one, which for the marks is "not known", and for the time is the owner not telling it, for a while.)
use std::cell::Cell;
use std::thread::sleep;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, CreateWindowAux, GetPropertyReply, Time, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, NONE};

use super::Unreached;
use super::names::{self, KDE_HINT};
use crate::clipboard::backend::{Concealment, Keyed, TEXT_CAP};

/// How long an owner is waited for to answer a request.
const WAIT: Duration = Duration::from_millis(200);

/// How many 32-bit words of an answer are read: the list of targets of a clipboard is a few dozen atoms.
const ANSWER_WORDS: u32 = 4096;

/// How many 32-bit words of the text are read: [`TEXT_CAP`] bytes and a word more, so a text over it is told from one that is not.
const TEXT_WORDS: u32 = (TEXT_CAP / 4) as u32 + 1;

/// The most bytes of the list of addresses that is read (a list of files is a few kilobytes), and a word more, so a list over
/// it is told from one that is not.
const URI_CAP: u32 = 1024 * 1024;
const URI_WORDS: u32 = URI_CAP / 4 + 1;

/// A connection and the window it asks with.
pub struct Reader {
    conn: RustConnection,
    root: Window,
    window: Window,
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    uri_list: Atom,
    /// The targets of the text (see `names::X11_TEXT_TARGETS`), each with whether it is Latin-1.
    text_targets: Vec<(Atom, bool)>,
    incr: Atom,
    /// Where the owner's answers are put: one property for each request, in turn (`slot` is the next), so a late answer to
    /// one is not taken for the answer to the next.
    properties: Vec<Atom>,
    slot: Cell<usize>,
    /// The owner that did not answer for `TIMESTAMP`, and when it was found not to: it is asked again after a while, so one
    /// answer that was slow does not keep the owner's pictures from being found for as long as it owns the clipboard.
    silent: Option<(Window, Instant)>,
    /// The owner that did not answer for the targets (the marks), and the one that did not answer for the text, each with
    /// when: it is not asked the same again for [`names::QUIET_FOR`], so a slow owner does not cost the wait at every look.
    quiet_marks: Option<(Window, Instant)>,
    quiet_text: Option<(Window, Instant)>,
}

/// What an owner did when asked for a target.
enum Answer {
    /// The property it put on our window.
    Data(GetPropertyReply),
    /// It did not answer in time.
    Silent,
    /// It said it has nothing in that form (at once).
    Refused,
    /// The clipboard had another owner by the time the answer was read, so it is not about the clipboard that is there.
    Moved,
}

impl Reader {
    /// Connects to the X server of the session and makes the window.
    pub fn connect() -> Result<Self, Unreached> {
        let (conn, screen) = RustConnection::connect(None)?;
        let root = conn.setup().roots.get(screen).ok_or(Unreached)?.root;
        let window = make_window(&conn, root)?;
        let clipboard = atom(&conn, b"CLIPBOARD", false)?;
        let targets = atom(&conn, b"TARGETS", false)?;
        let timestamp = atom(&conn, b"TIMESTAMP", false)?;
        let uri_list = atom(&conn, b"text/uri-list", false)?;
        let text_targets = names::X11_TEXT_TARGETS
            .iter()
            .map(|(name, latin1)| Ok((atom(&conn, name.as_bytes(), false)?, *latin1)))
            .collect::<Result<Vec<_>, Unreached>>()?;
        let incr = atom(&conn, b"INCR", false)?;
        let properties = (0..names::REPLY_SLOTS)
            .map(|slot| atom(&conn, names::reply_property_name(slot).as_bytes(), false))
            .collect::<Result<Vec<_>, _>>()?;
        conn.flush()?;

        Ok(Self {
            conn,
            root,
            window,
            clipboard,
            targets,
            timestamp,
            uri_list,
            text_targets,
            incr,
            properties,
            slot: Cell::new(0),
            silent: None,
            quiet_marks: None,
            quiet_text: None,
        })
    }

    /// A window that was asked with is retired for a new one: an owner that was left in the middle of giving a text in pieces
    /// writes the chunks it has to the window it was asked from, which is then gone, and not into a property of a later
    /// request (the owner is not told to start: its property is not deleted, see `ask`, and a slot that is used again would
    /// delete it).
    fn retire_window(&mut self) -> Result<(), Unreached> {
        let window = make_window(&self.conn, self.root)?;
        self.conn.destroy_window(std::mem::replace(&mut self.window, window))?;
        self.conn.flush()?;

        Ok(())
    }

    fn owner(&self) -> Result<Window, Unreached> {
        Ok(self.conn.get_selection_owner(self.clipboard)?.reply()?.owner)
    }

    /// The answer of `owner` to a request for `target`, put in the next property of our window.
    fn ask(&mut self, owner: Window, target: Atom, words: u32) -> Result<Answer, Unreached> {
        let slot = self.slot.get();
        self.slot.set(names::next_slot(slot));
        let property = self.properties.get(slot).copied().ok_or(Unreached)?;

        // What came before is the answer to an earlier request, which was not waited for to the end.
        while self.conn.poll_for_event()?.is_some() {}

        self.conn.delete_property(self.window, property)?;
        self.conn
            .convert_selection(self.window, self.clipboard, target, property, Time::CURRENT_TIME)?;
        self.conn.flush()?;

        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            let Some(event) = self.conn.poll_for_event()? else {
                sleep(Duration::from_millis(2));
                continue;
            };
            let Event::SelectionNotify(answer) = event else {
                continue;
            };
            // Not the answer to this request: it is not it, and the one that is may still come.
            if answer.requestor != self.window || answer.selection != self.clipboard || answer.target != target {
                continue;
            }
            if answer.property == NONE {
                return Ok(Answer::Refused);
            }
            if answer.property != property {
                continue;
            }

            // Not deleted when the owner means to give it in pieces: deleting it is what starts that, and it is not followed.
            let reply = self
                .conn
                .get_property(false, self.window, property, AtomEnum::ANY, 0, words)?
                .reply()?;
            if reply.type_ != self.incr {
                self.conn.delete_property(self.window, property)?;
            } else {
                // Left as it is, for the owner not to start; and the window that holds it is let go of (at most once for each
                // look at the clipboard: a look makes one request that is answered so).
                self.retire_window()?;
            }
            if self.owner()? != owner {
                return Ok(Answer::Moved);
            }

            return Ok(Answer::Data(reply));
        }

        Ok(Answer::Silent)
    }

    /// The change number of the clipboard: the owner and the time it took it at; 0 when nobody owns it; none when the owner
    /// does not tell the time.
    pub fn token(&mut self) -> Result<Option<u64>, Unreached> {
        let owner = self.owner()?;
        if owner == NONE {
            return Ok(Some(0));
        }
        if self
            .silent
            .is_some_and(|(silent, since)| silent == owner && names::silence_holds(since.elapsed()))
        {
            return Ok(None);
        }

        let time = match self.ask(owner, self.timestamp, 2)? {
            // Not an answer about this owner: nothing is known, and it is asked again.
            Answer::Moved => return Err(Unreached),
            Answer::Silent | Answer::Refused => None,
            Answer::Data(reply) => {
                let words: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();

                names::x11_time(reply.type_ == u32::from(AtomEnum::INTEGER), reply.format, &words)
            }
        };
        let Some(time) = time else {
            self.silent = Some((owner, Instant::now()));

            return Ok(None);
        };
        self.silent = None;

        Ok(Some((u64::from(owner) << 32) | u64::from(time)))
    }

    /// The text of the clipboard, asked of the owner as the library asks it (each of `names::X11_TEXT_TARGETS` in turn, until
    /// one is given) for at most [`TEXT_CAP`] bytes and a word more (the server hands over no more), and hashed: for an owner
    /// that tells no time, whose clipboard is found by hashing it. A text that the owner gives in pieces (`INCR`) is not
    /// read, only known to be large. `None` for no text, or an owner that did not answer in time (it is then left alone for a
    /// while).
    pub fn text_key(&mut self) -> Result<Option<Keyed>, Unreached> {
        let owner = self.owner()?;
        if owner == NONE || quiet(self.quiet_text, owner) {
            return Ok(None);
        }

        for (target, latin1) in self.text_targets.clone() {
            match self.ask(owner, target, TEXT_WORDS)? {
                Answer::Moved => return Err(Unreached),
                Answer::Refused => {}
                Answer::Silent => {
                    self.quiet_text = Some((owner, Instant::now()));

                    return Ok(None);
                }
                Answer::Data(reply) => {
                    let incr = reply.type_ == self.incr;
                    // The library takes an answer only of the type it asked for (or INCR) and gives up on any other
                    // ("incorrect type received"), so a text it would not read is not keyed here either.
                    if !incr && reply.type_ != target {
                        return Ok(None);
                    }

                    return Ok(names::x11_text_key(
                        incr,
                        reply.format,
                        reply.bytes_after,
                        &reply.value,
                        latin1,
                    ));
                }
            }
        }

        Ok(None)
    }

    /// The list of addresses (`text/uri-list`) of the clipboard, asked of the owner for at most [`URI_CAP`] bytes and a word
    /// more: to count what the library dropped from it (see `backend::FileList`). `None` for no list, and for one that is
    /// not given whole (in pieces, with more left, of another type than asked), that the owner refused or did not answer in
    /// time, or that was the answer of another owner than the one asked: it is then not counted.
    pub fn uri_list(&mut self) -> Result<Option<Vec<u8>>, Unreached> {
        let owner = self.owner()?;
        if owner == NONE {
            return Ok(None);
        }

        let Answer::Data(reply) = self.ask(owner, self.uri_list, URI_WORDS)? else {
            return Ok(None);
        };
        let whole = reply.type_ == self.uri_list && reply.format == 8 && reply.bytes_after == 0;
        if !whole
            || reply.value.is_empty()
            || u64::try_from(reply.value.len()).is_ok_and(|len| len > u64::from(URI_CAP))
        {
            return Ok(None);
        }

        Ok(Some(reply.value))
    }

    /// Whether the owner marks what it offers as a secret. A clipboard that nobody owns is nothing to mark; an owner that
    /// does not say what it offers, or says it in a way that is not whole or not understood, is not known not to.
    pub fn concealment(&mut self) -> Result<Concealment, Unreached> {
        let owner = self.owner()?;
        if owner == NONE {
            return Ok(Concealment::Plain);
        }
        // An owner that did not tell what it offers is not known to mark nothing, and is not asked again at once.
        if quiet(self.quiet_marks, owner) {
            return Ok(Concealment::Unknown);
        }
        // The atom exists only once a program has named it: when none has, nothing is marked with it.
        let hint = atom(&self.conn, KDE_HINT.as_bytes(), true)?;

        let reply = match self.ask(owner, self.targets, ANSWER_WORDS)? {
            Answer::Data(reply) => reply,
            Answer::Silent | Answer::Refused => {
                self.quiet_marks = Some((owner, Instant::now()));

                return Ok(Concealment::Unknown);
            }
            Answer::Moved => return Ok(Concealment::Unknown),
        };
        let offered: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();

        Ok(names::x11_targets_concealment(
            reply.type_ == u32::from(AtomEnum::ATOM),
            reply.format,
            reply.bytes_after,
            &offered,
            Some(hint).filter(|hint| *hint != NONE),
        ))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // The connection closing ends the window as well: this only tells the server sooner.
        self.conn.destroy_window(self.window).ok();
        self.conn.flush().ok();
    }
}

/// A window of our own, as small as can be, that the owners put their answers on.
fn make_window(conn: &RustConnection, root: Window) -> Result<Window, Unreached> {
    let window = conn.generate_id()?;

    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::COPY_FROM_PARENT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )?;

    Ok(window)
}

/// Whether `owner` is the one that did not answer, `since` a time that is not long ago.
fn quiet(was: Option<(Window, Instant)>, owner: Window) -> bool {
    was.is_some_and(|(quiet, since)| quiet == owner && names::quiet_holds(since.elapsed()))
}

/// The atom named `name`; with `only_if_exists`, `NONE` when no program has made it.
fn atom(conn: &RustConnection, name: &[u8], only_if_exists: bool) -> Result<Atom, Unreached> {
    Ok(conn.intern_atom(only_if_exists, name)?.reply()?.atom)
}
