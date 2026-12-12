// SPDX-License-Identifier: AGPL-3.0-only
//! Fichiers vendoriés du framework de tableaux (Vega-Lite) : servis par le
//! serveur, jamais par un CDN. Les trois bibliothèques sont embarquées dans le
//! binaire (include_str!) depuis `vendor/vega/`, versions figées listées dans
//! `VERSIONS.md` avec leurs empreintes sha256. La page de tableau de bord
//! injecte leur contenu inline (aucun <script src>, aucune requête réseau à
//! l'exécution) ; la route locale sert surtout à exposer et vérifier les
//! fichiers, et à servir l'attestation des versions.

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

/// Contenu des trois bibliothèques, embarqué au moment de la compilation.
pub const VEGA: &str = include_str!("../vendor/vega/vega.min.js");
pub const VEGA_LITE: &str = include_str!("../vendor/vega/vega-lite.min.js");
pub const VEGA_EMBED: &str = include_str!("../vendor/vega/vega-embed.min.js");
/// Attestation des versions, poids et empreintes (voir le dossier vendor/vega).
pub const VERSIONS: &str = include_str!("../vendor/vega/VERSIONS.md");
/// Licences BSD-3 des trois paquets, copiées telles quelles depuis npm.
pub const VEGA_LICENSE: &str = include_str!("../vendor/vega/vega-LICENSE.txt");
pub const VEGA_LITE_LICENSE: &str = include_str!("../vendor/vega/vega-lite-LICENSE.txt");
pub const VEGA_EMBED_LICENSE: &str = include_str!("../vendor/vega/vega-embed-LICENSE.txt");

/// Nom du fichier demandé → (contenu, type MIME).
fn asset(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "vega.min.js" => Some((VEGA, "text/javascript; charset=utf-8")),
        "vega-lite.min.js" => Some((VEGA_LITE, "text/javascript; charset=utf-8")),
        "vega-embed.min.js" => Some((VEGA_EMBED, "text/javascript; charset=utf-8")),
        "VERSIONS.md" => Some((VERSIONS, "text/markdown; charset=utf-8")),
        "vega-LICENSE.txt" => Some((VEGA_LICENSE, "text/plain; charset=utf-8")),
        "vega-lite-LICENSE.txt" => Some((VEGA_LITE_LICENSE, "text/plain; charset=utf-8")),
        "vega-embed-LICENSE.txt" => Some((VEGA_EMBED_LICENSE, "text/plain; charset=utf-8")),
        _ => None,
    }
}

/// Route `/dash/vendor/{file}` : sert un fichier vendorié, versions figées.
pub async fn vendor_file(axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    let Some((content, mime)) = asset(&name) else {
        return (StatusCode::NOT_FOUND, "Fichier inconnu.").into_response();
    };
    // Versions figées : cache long immuable ; le contenu change de nom s'il
    // change (empreintes dans VERSIONS.md).
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable".to_string()),
        ],
        content,
    )
        .into_response()
}
