// Injection de delai pour test (LD_PRELOAD) : ralentit fsync/pread/pwrite des fichiers d'un dossier,
// seulement quand le fichier drapeau existe. Aucun effet sur le disque de l'hote (instance en tmpfs).
#define _GNU_SOURCE
#include <dlfcn.h>
#include <unistd.h>
#include <string.h>
#include <stdlib.h>
#include <time.h>
#include <stdio.h>
static int active(int fd) {
  static const char *flag, *dir; static long fs=-1, rd, wr;
  if (fs < 0) { flag=getenv("FI_FLAG"); dir=getenv("FI_DIR"); fs=getenv("FI_FSYNC_MS")?atol(getenv("FI_FSYNC_MS")):0;
    rd=getenv("FI_READ_MS")?atol(getenv("FI_READ_MS")):0; wr=getenv("FI_WRITE_MS")?atol(getenv("FI_WRITE_MS")):0; }
  if (!flag || !dir || access(flag, F_OK) != 0) return 0;
  char p[64], t[512]; snprintf(p, sizeof p, "/proc/self/fd/%d", fd);
  ssize_t n = readlink(p, t, sizeof t - 1); if (n <= 0) return 0; t[n] = 0;
  return strncmp(t, dir, strlen(dir)) == 0;
}
static void nap(const char *name) { long ms = getenv(name) ? atol(getenv(name)) : 0; if (ms > 0) { struct timespec ts = { ms/1000, (ms%1000)*1000000L }; nanosleep(&ts, 0); } }
#define WRAP(ret, fn, args, call, env) ret fn args { static ret (*real) args; if(!real) real = dlsym(RTLD_NEXT, #fn); if (active(fd)) nap(env); return real call; }
WRAP(int, fsync, (int fd), (fd), "FI_FSYNC_MS")
WRAP(int, fdatasync, (int fd), (fd), "FI_FSYNC_MS")
WRAP(ssize_t, pread, (int fd, void *b, size_t n, off_t o), (fd,b,n,o), "FI_READ_MS")
WRAP(ssize_t, pread64, (int fd, void *b, size_t n, off_t o), (fd,b,n,o), "FI_READ_MS")
WRAP(ssize_t, pwrite, (int fd, const void *b, size_t n, off_t o), (fd,b,n,o), "FI_WRITE_MS")
WRAP(ssize_t, pwrite64, (int fd, const void *b, size_t n, off_t o), (fd,b,n,o), "FI_WRITE_MS")
