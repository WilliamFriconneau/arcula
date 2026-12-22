// SPDX-License-Identifier: AGPL-3.0-only
//! Public page « Brancher Scribe à votre IA » : readable without signing in.
//! Third-party steps come from each vendor's documentation, read on the date shown on the page.

use axum::{
    extract::State,
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
};

use crate::i18n::Language;
use crate::site::{escape, external_base, localized_page};
use crate::App;

const CONSENT: &[u8] = include_bytes!("tutorial/autorisation.png");
const GRANTS: &[u8] = include_bytes!("tutorial/acces.png");

const ENGLISH_BODY: &str = include_str!("tutorial/brancher.en.html");

const FRENCH_BODY: &str = r##"<h1>Brancher Scribe à votre IA</h1>
<p>Quatre étapes : avoir une mémoire, y mettre des données, la relier à votre assistant, garder la main sur ses accès.</p>
<p><a href="#compte">1. Votre mémoire</a> · <a href="#donnees">2. Vos données</a> · <a href="#assistant">3. Votre assistant</a> · <a href="#acces">4. Les accès</a></p>

<h2 id="compte">1. Avoir une mémoire Scribe</h2>
<div class="card">
  <h3>Avec un compte Loculus</h3>
  <p>Le compte Loculus se crée <strong>sur invitation</strong> : l'inscription n'est pas ouverte à tous. Si vous avez reçu un lien d'invitation, ouvrez-le et suivez les écrans. Si vous avez déjà un compte, choisissez <strong>Se connecter avec Loculus</strong> sur la <a href="/">page de connexion</a>.</p>
</div>
<div class="card">
  <h3>Sur votre propre serveur</h3>
  <p>Scribe est un logiciel libre. Des programmes prêts à l'emploi sont publiés pour Linux, macOS et Windows : il n'y a ni Git ni Rust à installer. Il vous faut un ordinateur qui reste allumé.</p>
  <ol>
    <li>Sur la page des versions (« Releases ») du dépôt du logiciel, téléchargez l'archive de votre système : <code>x86_64-linux.tar.gz</code>, <code>aarch64-macos.tar.gz</code> (Mac à puce Apple) ou <code>x86_64-windows.zip</code>. Le fichier <code>.sha256</code> de même nom sert à vérifier le téléchargement.</li>
    <li>Décompressez l'archive, puis ouvrez un terminal dans le dossier obtenu et lancez :</li>
  </ol>
  <pre data-copy>./scribe init
./scribe serve</pre>
  <p class="muted">Sous Windows, dans PowerShell : <code>.\scribe.exe init</code> puis <code>.\scribe.exe serve</code>. Si macOS refuse d'ouvrir le programme, tapez <code>xattr -d com.apple.quarantine ./scribe</code> ; si Windows affiche un avertissement, choisissez « Informations complémentaires » puis « Exécuter quand même ».</p>
  <p>Ouvrez ensuite <code>http://127.0.0.1:8791</code> sur cet ordinateur et créez le premier compte.</p>
  <p class="muted">Sous Linux, pour un service qui démarre tout seul avec l'ordinateur : <code>sudo ARCULA_BIN=./scribe sh install-linux.sh</code> (le script est dans l'archive).</p>
  <p class="muted">Par défaut, seul cet ordinateur peut s'y connecter : les outils installés dessus (Claude Code, Codex…) fonctionnent. Les assistants en ligne (Claude, ChatGPT, Gemini, Mistral) demandent une adresse publique en HTTPS : voyez les deux solutions ci-dessous, sans compte Loculus.</p>
</div>
<div class="card">
  <h3>Sans compte Loculus : votre propre nom de domaine</h3>
  <p>Pour les assistants en ligne, qui doivent joindre votre serveur depuis Internet, en HTTPS.</p>
  <ol>
    <li>Choisissez un nom de domaine et créez chez son registrar un enregistrement DNS (A, ou AAAA en IPv6) <code>scribe.example.com</code> qui pointe vers l'adresse publique de votre serveur. Ouvrez les ports 80 et 443 de votre box ou de votre pare-feu vers cet ordinateur.</li>
    <li>Installez un reverse proxy qui obtient lui-même le certificat HTTPS, par exemple Caddy. Son fichier <code>Caddyfile</code> :
<pre data-copy>scribe.example.com {
    reverse_proxy 127.0.0.1:8791
}</pre></li>
    <li>Donnez son adresse à Scribe. Sous Linux, avec le service du script d'installation :
<pre data-copy>sudo systemctl edit arcula.service
# ajoutez ces lignes :
# [Service]
# Environment=ARCULA_PUBLIC_URL=https://scribe.example.com
# Environment=ARCULA_PUBLIC=true
sudo systemctl restart arcula</pre>
Sous macOS ou Windows, ou à la main, définissez ces deux variables d'environnement avant <code>scribe serve</code>.</li>
    <li>L'adresse à coller dans votre assistant (client MCP) :
<pre data-copy>https://scribe.example.com/mcp</pre></li>
  </ol>
</div>
<div class="card">
  <h3>Sans compte Loculus : Tailscale, en accès privé</h3>
  <p>Sans nom de domaine ni port ouvert : seuls vos appareils, connectés au même compte Tailscale, joignent le serveur.</p>
  <ol>
    <li>Installez Tailscale sur le serveur et sur chacun de vos appareils, et connectez-les au même compte. Dans la console d'administration Tailscale, activez les certificats HTTPS.</li>
    <li>Sur le serveur :
<pre data-copy>sudo tailscale serve --bg 8791
tailscale serve status</pre>
La seconde commande affiche l'adresse HTTPS du serveur, qui se termine par <code>ts.net</code> ; notez-la.</li>
    <li>Donnez cette adresse à Scribe, comme ci-dessus : <code>Environment=ARCULA_PUBLIC_URL=&lt;adresse affichée&gt;</code> et <code>Environment=ARCULA_PUBLIC=true</code>, puis redémarrez le service.</li>
    <li>L'adresse à coller dans votre assistant (client MCP) :
<pre data-copy>&lt;adresse affichée&gt;/mcp</pre></li>
  </ol>
  <p class="muted">Cette adresse n'est visible que de vos appareils Tailscale : Claude Code, Codex, VS Code et les autres outils installés sur ces appareils fonctionnent ; les assistants en ligne, qui appellent depuis leurs propres serveurs, ne peuvent pas l'atteindre. N'activez pas <code>tailscale funnel</code> : il ouvrirait le serveur à tout Internet.</p>
</div>

<h2 id="donnees">2. Y faire entrer des données</h2>
<div class="card">
  <ul>
    <li><strong>Des notes :</strong> écrivez dans le <a href="/journal">Journal</a>, ou demandez à votre assistant, une fois branché : « Note dans Scribe que la révision du vélo est prévue en mars. »</li>
    <li><strong>Des fichiers :</strong> ouvrez <a href="/app/files">Fichiers</a>, choisissez un espace, puis <strong>Ajouter un fichier</strong> (PDF, CSV, OFX, image ou tableur, 8 Mo au maximum). L'espace doit déjà exister : une première note le crée.</li>
    <li><strong>Une ancienne mémoire :</strong> seul le propriétaire de l'instance peut reprendre un export déposé sur le serveur. L'envoi d'un fichier zip depuis le navigateur n'est pas encore possible.</li>
    <li><strong>Relevés d'un iPhone (activité, sommeil) :</strong> l'application qui les envoie n'est pas encore proposée au public.</li>
  </ul>
</div>

<h2 id="assistant">3. Brancher votre assistant</h2>
<p>L'adresse à donner à chaque assistant (le « serveur MCP », c'est-à-dire la prise sur laquelle il se branche) :</p>
<pre data-copy>@@URL@@</pre>
<p>La première fois, une page Scribe s'ouvre. Connectez-vous, vérifiez le nom de l'application, cochez les droits voulus, puis <strong>Autoriser</strong>.</p>
<p><img src="/brancher/autorisation.png" alt="Écran Scribe « Autoriser l'accès » avec les cases lire, écrire et déposer" style="max-width:100%;border:1px solid var(--line);border-radius:12px"></p>
<p class="muted">Capture d'une instance d'essai avec un compte inventé. Seuls Claude Code et Codex ont été essayés de bout en bout avec Scribe. Pour les autres, les étapes viennent de la documentation officielle de chaque éditeur, consultée le 10 décembre 2026, sans capture de leurs écrans. Les questions sont des exemples à adapter.</p>

<div class="card">
  <h3>Claude (web et application de bureau)</h3>
  <ol>
    <li><a class="btn" href="@@CLAUDE@@" target="_blank" rel="noopener">Ajouter à Claude</a></li>
    <li>Claude ouvre son formulaire déjà rempli. Vérifiez l'adresse, puis <strong>Continuer</strong>. Gardez les réglages détectés.</li>
    <li>Cliquez sur <strong>Ajouter</strong>, connectez-vous si Claude le propose, puis autorisez sur la page Scribe.</li>
  </ol>
  <p class="muted">Si le formulaire ne s'ouvre pas : <code>claude.ai/customize/connectors</code>, <strong>Add</strong>, <strong>Add custom connector</strong>, puis collez l'adresse.</p>
  <p class="muted">L'offre gratuite permet un seul connecteur personnalisé. En Team et Enterprise, un propriétaire l'ajoute d'abord pour l'organisation.</p>
  <p><strong>À demander :</strong> « Que dit ma todo dans Scribe ? »</p>
  <p class="muted"><a href="https://claude.com/docs/connectors/custom/add-unlisted">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Claude Code (essayé)</h3>
  <pre data-copy>claude mcp add --transport http scribe @@URL@@
claude mcp login scribe
claude mcp get scribe</pre>
  <p>Résultat obtenu sur l'instance d'essai :</p>
  <pre>Authenticated with "scribe". Its tools are now available in Claude Code.
scribe:
  Status: ✔ Connected
  Type: http</pre>
  <p><strong>À demander :</strong> « Cherche dans Scribe ce que j'ai noté sur ce projet. »</p>
  <p class="muted"><a href="https://code.claude.com/docs/en/mcp">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>ChatGPT (sur le web)</h3>
  <ol>
    <li>Ouvrez <code>chatgpt.com/plugins</code>, choisissez le bouton <strong>+</strong>, puis <strong>Add custom MCP server</strong>.</li>
    <li>Donnez un nom, puis collez l'adresse dans <strong>Server URL</strong>, sous <strong>Connection</strong>.</li>
    <li>Choisissez l'authentification <strong>OAuth</strong>.</li>
    <li>Lisez l'avertissement, choisissez <strong>I understand and want to continue</strong>, puis <strong>Create as a plugin</strong>.</li>
    <li>Installez le plugin, puis appelez-le avec <code>@</code> dans la zone de saisie.</li>
  </ol>
  <p class="muted">ChatGPT demande confirmation avant d'écrire. La page consultée ne précise pas quels abonnements y ont droit.</p>
  <p><strong>À demander :</strong> « @Scribe résume mes notes de cette semaine. »</p>
  <p class="muted"><a href="https://developers.openai.com/api/docs/guides/custom-mcp-server">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Codex, en ligne de commande (essayé)</h3>
  <pre data-copy>codex mcp add scribe --url @@URL@@
codex mcp list</pre>
  <p>L'ajout ouvre de lui-même la page d'autorisation. Résultat obtenu sur l'instance d'essai :</p>
  <pre>Successfully logged in.
Name    Url                 Bearer Token Env Var  Status   Auth
scribe  @@URL@@  -  enabled  OAuth</pre>
  <p><strong>À demander :</strong> « Ajoute dans Scribe une note qui résume ce que nous venons de décider. »</p>
  <p class="muted"><a href="https://learn.chatgpt.com/docs/extend/mcp?surface=cli">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Gemini (sur le web)</h3>
  <p class="warn"><strong>Pas disponible depuis la France :</strong> Google réserve les applications personnalisées aux personnes majeures situées aux États-Unis, avec un compte Google personnel, en anglais.</p>
  <ol>
    <li>Sur <code>gemini.google.com</code>, ouvrez <strong>Settings</strong>, puis <strong>Connected Apps</strong>.</li>
    <li>Sous <strong>Custom apps</strong>, choisissez <strong>Add a custom app</strong>.</li>
    <li>Collez l'adresse, choisissez <strong>Next</strong> et suivez les écrans.</li>
  </ol>
  <p><strong>À demander :</strong> « What is on my to-do list in Scribe? »</p>
  <p class="muted"><a href="https://support.google.com/gemini/answer/17209137?hl=en">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Gemini CLI</h3>
  <pre data-copy>gemini mcp add --transport http scribe @@URL@@</pre>
  <p>Puis, dans Gemini CLI :</p>
  <pre data-copy>/mcp auth scribe</pre>
  <p><strong>À demander :</strong> « Liste les espaces de ma mémoire Scribe. »</p>
  <p class="muted"><a href="https://github.com/google-gemini/gemini-cli/blob/main/docs/tools/mcp-server.md">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Mistral Vibe (mode Work, sur le web)</h3>
  <ol>
    <li>Ouvrez la page <strong>Connectors</strong>, puis <strong>+ Add Connector</strong>, onglet <strong>Custom MCP Connector</strong>.</li>
    <li>Donnez un nom sans espace (<code>scribe</code>) et collez l'adresse dans <strong>Server URL</strong>.</li>
    <li>Choisissez <strong>Connect</strong>, puis autorisez sur la page Scribe.</li>
  </ol>
  <p class="muted">L'ajout est réservé à l'administrateur. En offre gratuite ou Pro, c'est par défaut le titulaire du compte.</p>
  <p><strong>À demander :</strong> « Retrouve dans Scribe mes notes sur la maison. »</p>
  <p class="muted"><a href="https://docs.mistral.ai/vibe/work/web/connectors/mcp-connectors">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Mistral Vibe, en ligne de commande</h3>
  <pre data-copy>vibe mcp add scribe --transport streamable-http --url @@URL@@</pre>
  <p><strong>À demander :</strong> « Quelles décisions sont notées dans Scribe pour ce projet ? »</p>
  <p class="muted"><a href="https://docs.mistral.ai/vibe/code/cli/mcp-servers">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>VS Code (Copilot)</h3>
  <ol>
    <li>Ouvrez la palette de commandes et lancez <strong>MCP: Add Server</strong>.</li>
    <li>Choisissez <strong>HTTP</strong>, collez l'adresse, puis donnez le nom <code>scribe</code>.</li>
    <li>Acceptez la demande de confiance et autorisez sur la page Scribe.</li>
  </ol>
  <p><strong>À demander :</strong> « Cherche dans Scribe les notes liées à ce dépôt. »</p>
  <p class="muted"><a href="https://code.visualstudio.com/docs/agent-customization/mcp-servers">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>OpenCode</h3>
  <pre data-copy>opencode mcp add scribe --url @@URL@@
opencode mcp auth scribe
opencode mcp list</pre>
  <p><strong>À demander :</strong> « Lis ma todo dans Scribe. »</p>
  <p class="muted"><a href="https://opencode.ai/docs/mcp-servers/">Documentation officielle</a></p>
</div>

<div class="card">
  <h3>Un autre outil</h3>
  <p>S'il accepte un serveur MCP distant, donnez-lui l'adresse ci-dessus. S'il ne sait pas ouvrir la page d'autorisation, créez une clé dans <a href="/connexions#cles-api">Connexions</a>, section « Clés pour vos assistants », et ajoutez l'en-tête <code>Authorization: Bearer votre-clé</code>. La clé n'est affichée qu'une fois : ne la partagez pas.</p>
</div>

<div class="card">
  <h3>Dictée vocale</h3>
  <p>Votre serveur peut aussi transcrire votre voix. Ouvrez <a href="/voice">Transcription</a>, puis <strong>Clés de dictée</strong> : donnez un nom à la clé, choisissez sa durée et ce qu'elle peut faire, puis <strong>Créer la clé</strong>. La clé commence par <code>lv_</code> et n'est affichée qu'une seule fois : copiez-la tout de suite dans votre application de dictée.</p>
  <p>L'application l'envoie comme les autres clés (<code>Authorization: Bearer lv_…</code>) à <code>https://scribe.example.com/v1/audio/transcriptions</code>, au format OpenAI. Avec « Dictée seule », la clé rend le texte et rien d'autre. Avec « Dictée et dépôt de notes », elle peut aussi déposer un enregistrement, qui devient une note. Elle ne lit jamais vos notes. Le droit se change sur la même page. Pour arrêter la clé, utilisez <strong>Révoquer</strong>. Une clé révoquée ou expirée est refusée aussitôt.</p>
</div>

<h2 id="acces">4. Ce que l'IA peut faire, et comment l'arrêter</h2>
<div class="card">
  <ul>
    <li><strong>Lire</strong> (<code>read</code>) : lire vos notes et vos bases.</li>
    <li><strong>Écrire</strong> (<code>write</code>) : écrire, modifier et organiser.</li>
    <li><strong>Déposer</strong> (<code>deposit</code>) : ajouter des notes sans les relire.</li>
  </ul>
  <p>Ne cochez que le nécessaire : pour de simples questions, <strong>Lire</strong> suffit. Un droit à part, réservé aux applications d'envoi santé, permet de déposer des relevés dans un seul espace sans lire aucune valeur.</p>
  <p class="muted">Ce que l'assistant lit lui est transmis : les règles de son éditeur s'appliquent alors à ces données.</p>
</div>
<div class="card">
  <h3>Retirer un accès</h3>
  <p>Ouvrez <a href="/connexions">Connexions</a>, choisissez <strong>Gérer</strong> sur la ligne de l'assistant, puis <strong>Retirer l'accès</strong>. Pour une clé API, révoquez-la dans la section Clés pour vos assistants.</p>
  <p><img src="/brancher/acces.png" alt="Fenêtre d'un assistant connecté avec le bouton Retirer l'accès" style="max-width:100%;border:1px solid var(--line);border-radius:12px"></p>
</div>
<p><a href="/">Retour à l'accueil</a> · <a href="/account">Mon compte</a></p>"##;

/// Opens the "add custom connector" form of Claude with the name and the address filled in; the
/// person checks and confirms there (claude.com/docs/connectors/building/directory-vs-custom).
pub(crate) fn claude_link(address: &str) -> String {
    format!(
        "https://claude.ai/customize/connectors?modal=add-custom-connector&connectorName=Scribe&connectorUrl={}",
        crate::ui::enc(address)
    )
}

/// Opens VS Code on the installation of the server (code.visualstudio.com/api/extension-guides/ai/mcp).
pub(crate) fn vscode_link(address: &str) -> String {
    let server = serde_json::json!({ "name": "scribe", "type": "http", "url": address }).to_string();
    format!("vscode:mcp/install?{}", crate::ui::enc(&server))
}

pub async fn page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let (title, body) = match language {
        Language::French => ("Brancher Scribe à votre IA", FRENCH_BODY),
        Language::English => ("Connect Scribe to your AI", ENGLISH_BODY),
    };
    let address = format!("{}/mcp", external_base(&app, &headers));
    localized_page(
        language,
        title,
        &body.replace("@@URL@@", &escape(&address)).replace("@@CLAUDE@@", &escape(&claude_link(&address))),
        false,
    )
}

fn png(bytes: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, "image/png")], bytes).into_response()
}

pub async fn consent_image() -> Response {
    png(CONSENT)
}

pub async fn grants_image() -> Response {
    png(GRANTS)
}
