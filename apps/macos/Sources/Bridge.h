// Bridging header: the C edge of the Rust core (crates/bridge-ffi).
// Swift only wraps; the Rust side decides and computes.
#ifndef SCRIBE_BRIDGE_H
#define SCRIBE_BRIDGE_H
#import <Foundation/Foundation.h>

/// Keeps an audio file in the outbox. 0 when it is safe.
int scribe_keep_audio(const char *outbox, const char *path, const char *title);
/// Tries to send everything that waits. Returns what still waits (-1 on error).
long scribe_flush(const char *outbox, const char *server, const char *key);
/// 1 when the server answers and the key is accepted.
int scribe_check(const char *server, const char *key);
/// Counts of the outbox, through pointers. 0 when it could be read.
int scribe_outbox_counts(const char *outbox, long *waiting, long *sent);
/// The titles of what waits, as one JSON array; caller frees with scribe_free.
char *scribe_outbox_waiting_titles(const char *outbox);
void scribe_free(char *ptr);

#endif
