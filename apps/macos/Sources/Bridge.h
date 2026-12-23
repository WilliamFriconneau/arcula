// Bridging header: the C edge of the Rust core (crates/bridge-ffi).
// Swift only wraps; the Rust side decides and computes.
#ifndef SCRIBE_BRIDGE_H
#define SCRIBE_BRIDGE_H
#import <Foundation/Foundation.h>
#include <stdbool.h>
#include <stdint.h>

/// Keeps an audio file in the outbox. 0 when it is safe, 1 when the file is
/// empty (it is not an audio), 2 on any other failure, 3 on a panic in the
/// core.
int scribe_keep_audio(const char *outbox, const char *path, const char *title);
/// Tries to send everything that waits, once. Returns what still waits, the
/// refused items included; -1 on an error, -2 on a panic in the core. A
/// count is never negative.
long scribe_flush(const char *outbox, const char *server, const char *key);
/// Asks the server what became of the audios it took. Returns how many it
/// still works on; -1 on an error, -2 on a panic in the core.
long scribe_follow(const char *outbox, const char *server, const char *key);
/// What the outbox holds, newest first, as JSON; null when it cannot be read.
char *scribe_outbox_items(const char *outbox);
/// Takes one item off the outbox: 0 when it is gone.
int scribe_outbox_remove(const char *outbox, const char *id);
/// A sign-in by the browser: {"url", "pending"} or {"error"}; then, with the
/// address the browser came back to, {"access"} or {"error"}.
char *scribe_sign_in_start(const char *server, const char *redirect);
char *scribe_sign_in_finish(const char *pending, const char *callback);
/// A sign-in with a key: {"access"} or {"error"}.
char *scribe_key_access(const char *server, const char *key);
/// {"access"} to keep in place of the old one, {} when the old one still
/// does, or {"error"}.
char *scribe_access_renew(const char *access, int force);
/// The same access at the service's present address: {"access"} to keep in
/// place of the old one, or {} when it did not move.
char *scribe_access_moved(const char *access);
/// Whose access it is, asked to the server: {"account"} or {"error"}.
char *scribe_account(const char *access);
/// Leaves the server: the access ends there, then the outbox keeps only what
/// waits.
void scribe_sign_out(const char *access);
int scribe_outbox_leave(const char *outbox);
/// Writes an audio and its note in a folder, without a server. 0 when both
/// are there, 1 when the file is empty, 2 on any other failure, 3 on a panic
/// in the core, 4 when the folder is not there, 5 when it is read-only.
int scribe_folder_keep(const char *folder, const char *path, const char *title);
/// The folder's notes, newest first, as JSON; null when it cannot be read.
char *scribe_folder_notes(const char *folder);
/// Takes a finished recording: same outbox as scribe_keep_audio, and the file
/// leaves the recordings folder only once the outbox holds it whole.
/// 0 when it is safe, 1 when the file is empty, 2 on any other failure,
/// 3 on a panic in the core.
int scribe_take_recording(const char *outbox, const char *path, const char *title);
/// Takes a finished recording into a folder, like scribe_folder_keep. `at` is
/// when it began, in Unix time: the note's date; zero is now.
/// 0 when both are there, 1 when the file is empty, 2 on any other failure,
/// 3 on a panic, 4 when the folder is not there, 5 when it is read-only.
int scribe_take_recording_to_folder(const char *folder, const char *path, const char *title, int64_t at);
/// Reads an audio (16 kHz, mono, 32-bit float) with a speech model of this
/// machine. Long: never on the main thread. What was heard, as JSON to hand to
/// scribe_folder_write_text; null when the audio or the model cannot be read.
/// `progress` is told the percentage done, from the same thread.
char *scribe_transcribe(const char *model, const char *pcm, uint32_t threads, void (*progress)(int));
/// Puts what was heard into its note, then removes the audio unless it is to
/// be kept or nobody speaks in it; `nothing` is what the note says then.
/// 0 when it is written, 2 on any other failure, 3 on a panic, 4 when the
/// note is not there, 5 when it is read-only.
int scribe_folder_write_text(const char *folder, const char *note, const char *heard, bool keep_audio, const char *nothing);
/// Every text above goes back here once read.
void scribe_text_free(char *text);

#endif
