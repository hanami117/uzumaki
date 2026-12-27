// The popup: the song, then Up Next, the lyrics and the playlists
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasmoid

PlasmaExtras.Representation {
    id: details

    required property PlasmoidItem applet
    required property Uzumaki uzumaki

    Layout.minimumWidth: Kirigami.Units.gridUnit * 24
    Layout.preferredWidth: Kirigami.Units.gridUnit * 26
    Layout.minimumHeight: Kirigami.Units.gridUnit * 26
    Layout.preferredHeight: Kirigami.Units.gridUnit * 34

    collapseMarginsHint: true

    // Only what is on screen is asked for and counted
    readonly property bool open: applet.expanded
    Binding {
        target: details.uzumaki
        property: "wantsQueue"
        value: details.open && tabs.currentIndex === 0
    }
    Binding {
        target: details.uzumaki
        property: "wantsLyrics"
        value: details.open && tabs.currentIndex === 1
    }
    Binding {
        target: details.uzumaki
        property: "tick"
        value: !details.open ? 0 : tabs.currentIndex === 1 ? 150 : 500
    }

    Connections {
        target: details.applet
        function onExpandedChanged() {
            notice.visible = false;
        }
    }
    Connections {
        target: details.uzumaki
        function onFailed(message) {
            notice.text = message;
            notice.visible = true;
        }
    }

    header: PlasmaExtras.PlasmoidHeading {
        contentItem: RowLayout {
            spacing: Kirigami.Units.smallSpacing

            PlasmaExtras.Heading {
                Layout.fillWidth: true
                Layout.leftMargin: Kirigami.Units.smallSpacing
                level: 1
                text: "Uzumaki"
            }
            PlasmaComponents.ToolButton {
                icon.name: "window"
                text: i18n("Open")
                onClicked: {
                    details.applet.expanded = false;
                    details.uzumaki.act({ cmd: "show" });
                }
            }
        }
    }

    contentItem: ColumnLayout {
        spacing: Kirigami.Units.smallSpacing

        NowCard {
            Layout.fillWidth: true
            Layout.fillHeight: false // else it grows, and moves its buttons, when the list is short
            Layout.margins: Kirigami.Units.largeSpacing
            visible: details.uzumaki.song !== null
            uzumaki: details.uzumaki
        }

        PlasmaComponents.TabBar {
            id: tabs
            Layout.fillWidth: true

            PlasmaComponents.TabButton {
                text: i18n("Up Next")
            }
            PlasmaComponents.TabButton {
                text: i18n("Lyrics")
            }
            PlasmaComponents.TabButton {
                text: details.uzumaki.vinyl ? i18n("Albums") : i18n("Playlists")
            }
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: tabs.currentIndex

            PlasmaComponents.ScrollView {
                PlasmaComponents.ScrollBar.horizontal.policy: PlasmaComponents.ScrollBar.AlwaysOff

                ListView {
                    id: queue

                    // Just a count: rows then update in place and the list keeps its position
                    model: details.uzumaki.upNext.length
                    clip: true
                    reuseItems: true
                    topMargin: Kirigami.Units.smallSpacing
                    bottomMargin: Kirigami.Units.smallSpacing

                    delegate: SongRow {
                        required property int index
                        readonly property var before: details.uzumaki.upNext[index - 1] ?? null
                        width: queue.width
                        entry: details.uzumaki.upNext[index]
                        uzumaki: details.uzumaki
                        heading: !entry ? ""
                            : entry.suggested ? (before?.suggested ? "" : i18n("AutoPlay: similar songs"))
                            : entry.queued ? (before ? "" : i18n("Added by you"))
                            : before?.queued && details.uzumaki.status?.source ? i18n("From %1", details.uzumaki.status.source) : ""
                    }

                    PlasmaExtras.PlaceholderMessage {
                        anchors.centerIn: parent
                        width: parent.width - Kirigami.Units.gridUnit * 4
                        visible: queue.count === 0
                        text: details.uzumaki.song ? i18n("Nothing up next") : i18n("Nothing is playing")
                    }
                }
            }
            LyricsView {
                uzumaki: details.uzumaki
            }
            Collections {
                uzumaki: details.uzumaki
                wanted: details.open && tabs.currentIndex === 2
            }
        }

        Kirigami.InlineMessage {
            id: notice
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.smallSpacing
            type: Kirigami.MessageType.Error
            showCloseButton: true
        }
    }

    footer: PlasmaExtras.PlasmoidHeading {
        position: PlasmaComponents.ToolBar.Footer
        contentItem: RowLayout {
            spacing: Kirigami.Units.smallSpacing

            PlasmaComponents.Label {
                Layout.fillWidth: true
                Layout.leftMargin: Kirigami.Units.smallSpacing
                text: {
                    const status = details.uzumaki.status;
                    const speaker = status?.airplay;
                    if (speaker) {
                        const names = [speaker.name].concat(speaker.also ?? []).join(", ");
                        return speaker.connecting ? i18n("Connecting to %1", names) : i18n("On %1", names);
                    }
                    return details.uzumaki.song && status.source ? i18n("From %1", status.source) : "";
                }
                textFormat: Text.PlainText
                elide: Text.ElideRight
                opacity: 0.75
            }
            Kirigami.Icon {
                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                Layout.preferredHeight: Kirigami.Units.iconSizes.small
                source: volume.value <= 0 ? "audio-volume-muted" : volume.value < 0.5 ? "audio-volume-low" : "audio-volume-high"
            }
            PlasmaComponents.Slider {
                id: volume
                Layout.preferredWidth: Kirigami.Units.gridUnit * 7
                stepSize: 0.02 // with 20 steps or fewer the slider draws tick marks
                snapMode: PlasmaComponents.Slider.NoSnap
                Accessible.name: i18n("Volume")
                onMoved: send.start()

                Binding on value {
                    when: !volume.pressed && !send.running
                    value: details.uzumaki.status?.volume ?? 0
                    restoreMode: Binding.RestoreNone
                }
                // A drag sends ten a second at most, and always the last one
                Timer {
                    id: send
                    interval: 100
                    onTriggered: details.uzumaki.act({ cmd: "volume", to: { set: volume.value } })
                }
            }
        }
    }
}
