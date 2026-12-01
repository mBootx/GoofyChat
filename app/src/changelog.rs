//! In-app changelog modal shown once per version update and accessible from Settings.

use crate::{local_store, ui::Icon};
use dioxus::prelude::*;

pub const APP_VERSION: &str = "0.8.3";
const SEEN_KEY: &str = "goofychat.changelog_seen";

pub struct Release {
    pub version: &'static str,
    pub date: &'static str,
    pub title: &'static str,
    pub items: &'static [(&'static str, &'static str)],
}

pub const CHANGELOG: &[Release] = &[
    Release {
        version: "0.8.3",
        date: "2026-12-01",
        title: "Corrections & plus d'espace",
        items: &[
            ("Accueil", "La rangée de vos amis en haut de l'Accueil ne disparaît plus sous les publications."),
            ("15 Go par personne", "Votre espace de stockage passe de 5 à 15 Go."),
            ("Bannières animées", "Votre bannière de profil peut maintenant être un GIF animé."),
            ("Fichiers plus lourds", "100 Mo au moins partout (photo de profil, bannière, notes, stickers, polices, hymne, sonnerie), 400 Mo par fichier en discussion, vidéos de publication jusqu'à 380 Mo, de story jusqu'à 240 Mo, et gros fichiers jusqu'à 5 Go."),
        ],
    },
    Release {
        version: "0.8.2",
        date: "2026-12-01",
        title: "Notifications, sondages & plus",
        items: &[
            ("Notifications", "Les j'aime, commentaires, réponses et mentions sur vos publications s'affichent dans Activité, avec un badge."),
            ("Répondre et mentionner", "Répondez à un commentaire et mentionnez vos amis avec @ : ils sont prévenus."),
            ("Modifier et épingler", "Modifiez la légende d'une publication et épinglez-en une en haut de votre profil."),
            ("Envoyer une publication", "Envoyez une publication dans une discussion. Seuls les amis de son auteur peuvent l'ouvrir."),
            ("Brouillons", "Fermer la création d'une publication garde votre brouillon pour plus tard."),
            ("Vidéos automatiques", "Les vidéos du fil se lancent sans le son quand elles sont à l'écran."),
            ("Sondages", "Créez un sondage dans un groupe (trombone → Sondage), chiffré de bout en bout."),
            ("Historique des appels", "Chaque appel laisse une ligne dans la discussion : durée, ou appel manqué."),
            ("Micro coupé", "Pendant un appel, une icône indique qui a coupé son micro."),
        ],
    },
    Release {
        version: "0.8.1",
        date: "2026-12-01",
        title: "Publications & appels de groupe",
        items: &[
            ("Publications", "Partagez jusqu'à 10 photos ou vidéos avec une légende sur l'Accueil. Seuls vos amis les voient, et elles sont chiffrées de bout en bout."),
            ("J'aime et commentaires", "Aimez une publication (ou touchez deux fois la photo) et commentez-la. Les commentaires sont chiffrés eux aussi. Vos publications apparaissent sur votre profil."),
            ("Rejoindre un appel en cours", "Un bandeau « Appel en cours » apparaît dans le groupe tant que l'appel dure : un appui sur « Rejoindre » et vous y êtes, même après avoir manqué la sonnerie."),
            ("Faire sonner à nouveau", "Pendant un appel de groupe, faites sonner un membre qui a refusé ou manqué l'appel."),
            ("Partage d'écran en groupe", "Partagez votre écran dans un appel de groupe (ordinateur). Si plusieurs personnes partagent, choisissez l'écran à afficher en grand."),
        ],
    },    Release {
        version: "0.8.0",
        date: "2026-12-01",
        title: "Vos avis & mises à jour instantanées",
        items: &[
            ("Envoyer un avis", "Signalez un bug ou proposez une idée depuis les Réglages. La version de l'application est jointe automatiquement. Les avis ne sont pas chiffrés de bout en bout."),
            ("Interface mise à jour en direct", "Les nouveautés de l'interface arrivent désormais sans réinstaller l'application : un bandeau « Recharger » apparaît quand une version est prête. Chaque mise à jour est signée et vérifiée."),
            ("Version de l'interface", "Les Réglages indiquent la version de l'interface et celle de l'application installée."),
        ],
    },
    Release {
        version: "0.7.0",
        date: "2026-11-30",
        title: "Chiffrement intégral de bout en bout",
        items: &[
            ("Messages & médias chiffrés", "Tous vos messages, photos, vidéos, messages vocaux, réactions, modifications et épingles sont chiffrés de bout en bout (Olm / Megolm) avec expéditeur scellé : le serveur ne connaît ni le contenu ni qui écrit."),
            ("Stories, notes, profil & stickers privés", "Vos stories (et archives), notes 24 h, livre d'or, bibliothèque de stickers et la personnalisation de votre profil sont chiffrés pour vos amis uniquement."),
            ("Appels protégés de bout en bout", "Les offres WebRTC et candidats réseau voyagent désormais chiffrés d'appareil à appareil."),
            ("Phrase de récupération & appareils", "Protégez vos clés par une phrase de récupération, reliez un nouvel appareil par QR code ou code à 6 mots, et vérifiez les codes de sécurité à 20 chiffres de vos amis dans les Réglages."),
            ("Migration automatique", "Vos anciens messages, stories et personnalisations sont re-chiffrés automatiquement par l'application puis effacés en clair du serveur."),
        ],
    },
    Release {
        version: "0.6.2",
        date: "2026-11-30",
        title: "Groupes, épingles & souvenirs",
        items: &[
            ("Ajouter des membres", "Invitez vos amis dans un groupe existant depuis ses infos. Une ligne l'annonce à tout le monde."),
            ("Messages épinglés", "Épinglez un message en haut d'une discussion ; touchez-le pour y revenir, même s'il est ancien."),
            ("Réagir aux notes", "Envoyez un emoji sur la note d'un ami : il le reçoit dans votre discussion privée."),
            ("Ce jour-là", "L'accueil montre vos photos SelfHost-hub prises le même jour les années précédentes."),
            ("Mises à jour", "Les Réglages affichent la version installée et permettent de chercher une mise à jour à tout moment, aussi sur Android."),
            ("Sauvegardes automatiques", "Le serveur sauvegarde chaque nuit toutes les discussions et fichiers, chiffrés, et vérifie chaque sauvegarde."),
        ],
    },
    Release {
        version: "0.6.1",
        date: "2026-11-29",
        title: "Police du profil & éditeur rangé",
        items: &[
            ("Police du profil", "Choisissez une police intégrée ou importez un fichier .ttf/.otf/.woff2 pour toute votre carte de profil : bio, statut, badges, liens et livre d'or. Visible par tous."),
            ("Nom assorti", "La police du nom peut maintenant être « Identique au profil »."),
            ("Éditeur en catégories", "Modifier le profil s'organise en 8 catégories (Identité, À propos, Polices, Couleurs & thème, Avatar, Bannière & effets, Hymne, Livre d'or), avec l'aperçu en direct toujours visible."),
        ],
    },
    Release {
        version: "0.6.0",
        date: "2026-11-29",
        title: "Personnalisation extrême & gros fichiers",
        items: &[
            ("Profil ultra-custom", "Thème de carte complet, effets de nom animés, cadres & formes d'avatar, particules animées, styles de carte/bannière, hymne musical, scrapbook de stickers, badges, liens sociaux, bio enrichie et livre d'or."),
            ("Polices .ttf importées", "Importez n'importe quelle police .ttf/.otf/.woff2 pour toute l'application ou pour votre nom de profil visible par tous."),
            ("Palette sur mesure", "Personnalisez chaque couleur d'élément individuellement ou choisissez parmi 14 presets (AMOLED, Catppuccin, Cyberpunk, Terminal…)."),
            ("Sonneries .mp3", "Importez vos propres fichiers .mp3 comme sonnerie d'appel personnalisée."),
            ("Gros fichiers (1 Go · 24h)", "Envoyez des fichiers jusqu'à 1 Go en discussion sans compter dans votre quota : ils expirent automatiquement au bout de 24 h."),
            ("Caméra corrigée", "Les photos prises avec la caméra frontale ne sont plus inversées en miroir lors de l'enregistrement."),
            ("Nouveautés intégrées", "Ce journal des modifications s'ouvre après chaque mise à jour et reste consultable dans les Réglages."),
        ],
    },
    Release {
        version: "0.5.0",
        date: "2026-11-29",
        title: "Stickers, Notes & Décors",
        items: &[
            ("Bibliothèque de stickers", "Importez ou découpez au lasso vos propres stickers avec contour blanc."),
            ("Notes 24 h", "Partagez une humeur, une chanson ou une courte vidéo en haut des Messages."),
            ("Décors sur stories & photos", "Ajoutez textes, stickers et musiques sur vos stories et photos."),
            ("Glisser pour répondre", "Glissez un message vers la gauche pour y répondre rapidement."),
        ],
    },
    Release {
        version: "0.4.0",
        date: "2026-11-28",
        title: "Stories, Amis & Bureau",
        items: &[
            ("Stories 24 h & archives", "Publiez photos et vidéos avec archive privée et vues."),
            ("Profils enrichis", "Bannières, avatars animés, couleurs et polices de nom."),
            ("Application bureau", "Zone de notification, lancement au démarrage et mises à jour automatiques."),
        ],
    },
];

/// The interface's own version: the UI is updated live, independent of the installed shell.
pub async fn current_version() -> String {
    APP_VERSION.to_string()
}

pub fn should_show(version: &str) -> bool {
    match local_store::ls_get(SEEN_KEY) {
        Some(seen) => seen.trim() != version.trim(),
        None => true,
    }
}

pub fn mark_seen(version: &str) {
    local_store::ls_set(SEEN_KEY, version.trim());
}

#[component]
pub fn ChangelogModal(version: String, on_close: EventHandler<()>) -> Element {
    let mut show_older = use_signal(|| false);
    let latest = &CHANGELOG[0];
    let older = &CHANGELOG[1..];

    let ver = use_signal(|| version);
    let close = move |_| {
        mark_seen(&ver());
        on_close.call(());
    };

    rsx! {
        div { class: "backdrop changelog-backdrop", onclick: close,
            div { class: "sheet changelog-sheet", onclick: |e| e.stop_propagation(),
                div { class: "changelog-head",
                    div {
                        span { class: "changelog-badge", "Nouveautés v{latest.version}" }
                        h2 { "{latest.title}" }
                        div { class: "hint", "Publié le {latest.date}" }
                    }
                    button { class: "icon", title: "Fermer", onclick: close, Icon { name: "hangup" } }
                }
                div { class: "changelog-body",
                    ul { class: "changelog-list",
                        for (title, desc) in latest.items.iter() {
                            li { class: "changelog-item",
                                b { "{title}" }
                                span { "{desc}" }
                            }
                        }
                    }
                    if !older.is_empty() {
                        button {
                            class: "link changelog-toggle",
                            onclick: move |_| show_older.set(!show_older()),
                            if show_older() { "Masquer les versions précédentes" } else { "Voir les versions précédentes" }
                        }
                        if show_older() {
                            for rel in older.iter() {
                                div { key: "{rel.version}", class: "changelog-old",
                                    div { class: "changelog-old-head",
                                        b { "v{rel.version} — {rel.title}" }
                                        span { class: "hint", "{rel.date}" }
                                    }
                                    ul { class: "changelog-list",
                                        for (t, d) in rel.items.iter() {
                                            li { class: "changelog-item",
                                                b { "{t}" }
                                                span { "{d}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                button { class: "primary", onclick: close, "C'est parti !" }
            }
        }
    }
}
