// SPDX-License-Identifier: AGPL-3.0-only
// The rules of a call, tried without a Mac's sound:
// swiftc Sources/Detection.swift Regles/main.swift -o /tmp/regles && /tmp/regles

import Foundation

var échecs = 0
func vérifier(_ vrai: Bool, _ quoi: String, _ ligne: Int = #line) {
    if !vrai { échecs += 1 }
    print("\(vrai ? "ok   " : "ÉCHEC") \(quoi)\(vrai ? "" : " (ligne \(ligne))")")
}

let zéro = Date(timeIntervalSince1970: 1_800_000_000)
func t(_ s: TimeInterval) -> Date { zéro.addingTimeInterval(s) }
let teams = AppDAppel.nommée("Teams")!, chrome = AppDAppel.nommée("Chrome")!
let facetime = AppDAppel.nommée("FaceTime")!
let msTeams = "com.microsoft.teams2", chromeAide = "com.google.Chrome.helper"

do {
    var d = Détection()
    vérifier(d.tour(["com.apple.VoiceMemos"], à: t(0)).isEmpty, "une dictée n'est pas un appel")
    vérifier(d.tour([msTeams], à: t(2)) == [.début(teams)], "Teams prend le micro : un appel")
    vérifier(d.tour([msTeams], à: t(4)).isEmpty, "dit une seule fois")
    vérifier(d.tour([], à: t(6)).isEmpty, "le micro lâché un instant ne finit rien")
    vérifier(d.tour([msTeams], à: t(12)).isEmpty, "le casque a changé, l'appel continue")
    vérifier(d.tour([], à: t(20)).isEmpty, "lâché de nouveau")
    vérifier(d.tour([], à: t(36)) == [.fin(teams)], "15 s sans micro : fini")
    vérifier(d.tour([msTeams], à: t(38)) == [.début(teams)], "l'appel suivant")
}
do {
    var d = Détection()
    _ = d.tour([chromeAide], à: t(0))
    vérifier(d.appel == chrome, "l'aide d'un navigateur compte pour lui")
    d.écarter()
    vérifier(d.tour([chromeAide], à: t(2)).isEmpty, "arrêté à la main : ne repart pas tant qu'il tient le micro")
    vérifier(d.tour([chromeAide, msTeams], à: t(4)) == [.début(teams)], "un autre appel commence quand même")
    var e = Détection()
    _ = e.tour([chromeAide], à: t(0)); e.écarter()
    _ = e.tour([], à: t(2))
    vérifier(e.tour([chromeAide], à: t(4)) == [.début(chrome)], "micro lâché puis repris : un nouvel appel")
}
do {
    var d = Détection()
    vérifier(d.tour(["com.apple.avconferenced"], à: t(0)) == [.début(facetime)], "FaceTime par le service du système")
    vérifier(d.tour(["com.apple.avconferenced", msTeams], à: t(2)) == [.fin(facetime), .début(teams)], "Teams passe devant le service")
    var e = Détection()
    vérifier(e.tour([chromeAide, msTeams], à: t(0)) == [.début(teams)], "l'app d'appels avant le navigateur")
    var s = Détection()
    vérifier(s.tour(["com.apple.WebKit.GPU"], ignorées: ["Safari"], à: t(0)).isEmpty, "une app non surveillée n'est rien")
    _ = s.tour(["com.apple.WebKit.GPU"], à: t(2))
    vérifier(s.tour(["com.apple.WebKit.GPU"], ignorées: ["Safari"], à: t(4)) == [.fin(AppDAppel.nommée("Safari")!)], "décochée en cours d'appel : fini tout de suite")
}
do {
    vérifier(!RèglesDeRéunion.finie(moi: t(0), autres: t(100), à: t(270)), "un seul côté parle : ça continue")
    vérifier(RèglesDeRéunion.finie(moi: t(0), autres: t(100), à: t(280)), "3 minutes sans personne : fini")
    vérifier(Morceau("appel-61500.caf") == Morceau(côté: .appel, décalage: 61500), "un morceau se relit par son nom")
    vérifier(Morceau(Morceau(côté: .moi, décalage: -3).nom)?.décalage == 0, "jamais avant le début")
    vérifier(Morceau("reunion.json") == nil && Morceau("moi-x.caf") == nil && Morceau("moi-1.m4a") == nil, "rien d'autre n'est un morceau")
}
print(échecs == 0 ? "== Ok ==" : "== \(échecs) échec(s) ==")
exit(échecs == 0 ? 0 : 1)
