# Test de charge avec delai injecte

Simule un disque lent sans toucher au disque de la machine (aucun plafond cgroup d E/S) :
une bibliotheque LD_PRELOAD ajoute un delai aux fsync, lectures et ecritures des seuls fichiers
de l instance jetable (en tmpfs), une fois le fichier drapeau cree.

    gcc -shared -fPIC -O2 -o /tmp/fi.so fi.c -ldl
    cargo build --release --examples -p arcula-core   # exemple synth (base fictive)
    python3 -I load_inj.py <dossier du binaire arcula> <exemple synth> --fsync-ms 3000 --read-ms 100 --seconds 90 --janitor

Sortie JSON : ecart max des battements du chien de garde (>30 s = il serait tue), echecs de /healthz,
ecritures acceptees perdues, ecritures refusees mais ecrites (annonce a tort), reponses « resultat inconnu ».
