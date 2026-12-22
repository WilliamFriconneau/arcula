// Bridging header: the C edge of the Rust core (crates/bridge-ffi).
// Swift only wraps; the Rust side decides and computes.
#ifndef SCRIBE_BRIDGE_H
#define SCRIBE_BRIDGE_H
#import <Foundation/Foundation.h>

/// Keeps an audio file in the outbox. 0 when it is safe, 1 when the file is
/// empty (it is not an audio), 2 on any other failure, 3 on a panic in the
/// core.
int scribe_keep_audio(const char *outbox, const char *path, const char *title);
/// Tries to send everything that waits, once. Returns what still waits, the
/// refused items included; -1 on an error, -2 on a panic in the core. A
/// count is never negative.
long scribe_flush(const char *outbox, const char *server, const char *key);
/// 1 when the server answers and the key is accepted; 0 otherwise, -1 on a
/// panic in the core.
int scribe_check(const char *server, const char *key);
/// Counts of the outbox, through pointers: `waiting` (the refused ones
/// included), `refused`, `sent`. 0 when it could be read.
int scribe_outbox_counts(const char *outbox, long *waiting, long *refused, long *sent);
/// Writes an audio and its note in a folder, without a server. 0 when both
/// are there, 1 when the file is empty, 2 on any other failure, 3 on a panic
/// in the core, 4 when the folder is not there, 5 when it is read-only.
int scribe_folder_keep(const char *folder, const char *path, const char *title);
/// The folder's notes, newest first, as JSON; null when it cannot be read.
/// The text goes back to scribe_text_free.
char *scribe_folder_notes(const char *folder);
void scribe_text_free(char *text);

#endif
