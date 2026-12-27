// The library's playlists (in vinyl mode its albums); a click plays one
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.extras as PlasmaExtras

PlasmaComponents.ScrollView {
    id: page

    required property Uzumaki uzumaki
    property bool wanted: false

    property list<var> items: []
    property string problem: ""
    property bool loaded: false
    property string starting: "" // the one clicked: a long playlist takes Apple a few seconds

    onWantedChanged: read()

    function read() {
        if (!wanted || !uzumaki.running) {
            return;
        }
        uzumaki.request({ cmd: uzumaki.vinyl ? "albums" : "playlists" }, answer => {
            problem = answer.reply === "error" ? answer.message : "";
            items = answer.items ?? [];
            loaded = true;
        });
    }

    function play(item) {
        starting = item.id;
        uzumaki.request({ cmd: "play_collection", kind: item.kind, id: item.id, index: null }, answer => {
            starting = "";
            if (answer.reply === "error") {
                uzumaki.failed(answer.message);
            } else {
                uzumaki.refresh();
            }
        });
    }

    PlasmaComponents.ScrollBar.horizontal.policy: PlasmaComponents.ScrollBar.AlwaysOff

    ListView {
        id: view

        model: page.items.length
        clip: true
        reuseItems: true
        topMargin: Kirigami.Units.smallSpacing
        bottomMargin: Kirigami.Units.smallSpacing

        // Not beside the list: a ScrollView only sizes a list that is its first child
        Connections {
            target: page.uzumaki
            function onVinylChanged() {
                page.items = [];
                page.loaded = false;
                page.read();
            }
            function onRunningChanged() {
                page.items = [];
                page.loaded = false;
            }
            function onFailed() {
                page.starting = "";
            }
        }

        delegate: PlasmaComponents.ItemDelegate {
            id: row

            required property int index
            readonly property var item: page.items[index] ?? { id: "", title: "" }

            width: view.width
            enabled: page.starting === ""
            text: item.title
            onClicked: page.play(item)

            contentItem: RowLayout {
                spacing: Kirigami.Units.smallSpacing

                Kirigami.Icon {
                    Layout.preferredWidth: Kirigami.Units.iconSizes.small
                    Layout.preferredHeight: Kirigami.Units.iconSizes.small
                    source: row.item.favorites ? "starred-symbolic" : row.item.kind === "album" ? "media-optical-audio" : "view-media-playlist"
                }
                PlasmaComponents.Label {
                    Layout.fillWidth: true
                    text: row.item.kind === "album" && row.item.subtitle ? `${row.item.title} · ${row.item.subtitle}` : row.item.title
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    font.bold: page.uzumaki.song !== null && page.uzumaki.status.source === row.item.title
                }
                PlasmaComponents.BusyIndicator {
                    Layout.preferredWidth: Kirigami.Units.iconSizes.small
                    Layout.preferredHeight: Kirigami.Units.iconSizes.small
                    visible: page.starting !== "" && page.starting === row.item.id
                }
                PlasmaComponents.Label {
                    visible: (row.item.count ?? 0) > 0
                    text: row.item.count ?? ""
                    font.features: { "tnum": 1 }
                    opacity: 0.6
                }
            }
        }

        PlasmaExtras.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: view.count === 0 && page.loaded
            text: page.problem || (page.uzumaki.vinyl ? i18n("No albums") : i18n("No playlists"))
        }
    }
}
