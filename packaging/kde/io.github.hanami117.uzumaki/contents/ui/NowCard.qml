// The song that is on, and everything one does with it
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents

ColumnLayout {
    id: card

    required property Uzumaki uzumaki
    readonly property var status: uzumaki.status
    readonly property var song: uzumaki.song

    spacing: Kirigami.Units.smallSpacing

    component Control: PlasmaComponents.ToolButton {
        id: control
        display: PlasmaComponents.AbstractButton.IconOnly
        PlasmaComponents.ToolTip {
            text: control.text
        }
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: Kirigami.Units.largeSpacing

        Cover {
            Layout.preferredWidth: Kirigami.Units.gridUnit * 7
            Layout.preferredHeight: Layout.preferredWidth
            path: card.status?.cover ?? ""
        }
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            PlasmaComponents.Label {
                Layout.fillWidth: true
                text: card.song?.title ?? ""
                textFormat: Text.PlainText
                font.bold: true
                font.pointSize: Kirigami.Theme.defaultFont.pointSize * 1.15
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
            }
            PlasmaComponents.Label {
                Layout.fillWidth: true
                text: card.song?.artist ?? ""
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }
            PlasmaComponents.Label {
                Layout.fillWidth: true
                text: {
                    const at = card.uzumaki.record;
                    if (!at) {
                        return card.song?.album ?? "";
                    }
                    const side = String.fromCharCode(65 + Math.min(at.side, 25));
                    return at.over ? i18n("Side %1 is over", side)
                        : at.sides > 1 ? i18n("Side %1, song %2 of %3", side, at.song + 1, at.songs) : i18n("Song %1 of %2", at.song + 1, at.songs);
                }
                textFormat: Text.PlainText
                elide: Text.ElideRight
                font: Kirigami.Theme.smallFont
                opacity: 0.75
            }
            Item {
                Layout.fillHeight: true
            }
            RowLayout {
                spacing: 0

                Control {
                    visible: !card.uzumaki.vinyl
                    icon.name: "media-playlist-shuffle"
                    text: i18n("Shuffle")
                    checkable: true
                    checked: card.status?.shuffle === true
                    onClicked: {
                        checked = Qt.binding(() => card.status?.shuffle === true); // what Uzumaki says, not what was clicked
                        card.uzumaki.act({ cmd: "shuffle", on: card.status?.shuffle !== true });
                    }
                }
                Control {
                    visible: !card.uzumaki.vinyl
                    icon.name: "media-skip-backward"
                    text: i18n("Previous")
                    onClicked: card.uzumaki.act({ cmd: "prev" })
                }
                Control {
                    icon.name: card.uzumaki.active ? "media-playback-pause" : "media-playback-start"
                    icon.width: Kirigami.Units.iconSizes.medium
                    icon.height: Kirigami.Units.iconSizes.medium
                    text: card.uzumaki.record?.over ? i18n("Turn the record over") : card.uzumaki.active ? i18n("Pause") : i18n("Play")
                    onClicked: card.uzumaki.act({ cmd: "toggle" })
                }
                Control {
                    visible: !card.uzumaki.vinyl
                    icon.name: "media-skip-forward"
                    text: i18n("Next")
                    onClicked: card.uzumaki.act({ cmd: "next" })
                }
                Control {
                    readonly property string mode: card.status?.repeat ?? "off"
                    visible: !card.uzumaki.vinyl
                    icon.name: mode === "one" ? "media-playlist-repeat-song" : "media-playlist-repeat"
                    text: mode === "one" ? i18n("Repeat: this song") : mode === "all" ? i18n("Repeat: all") : i18n("Repeat: off")
                    checkable: true
                    checked: mode !== "off"
                    onClicked: {
                        checked = Qt.binding(() => mode !== "off");
                        card.uzumaki.act({ cmd: "repeat", mode: null }); // off, all, one
                    }
                }
                Control {
                    readonly property bool on: card.status?.favourite === true
                    // Absent: a song that can't have a star
                    visible: (card.status?.favourite ?? null) !== null
                    icon.name: on ? "starred-symbolic" : "non-starred-symbolic"
                    icon.color: on ? Kirigami.Theme.highlightColor : Kirigami.Theme.textColor
                    text: on ? i18n("Remove from Favourites") : i18n("Add to Favourites")
                    // By id: the song may change right before the click
                    onClicked: card.uzumaki.act({ cmd: "favourite", on: !on, id: card.song.id })
                }
            }
        }
    }
    RowLayout {
        Layout.fillWidth: true
        spacing: Kirigami.Units.smallSpacing

        PlasmaComponents.Label {
            text: card.uzumaki.time(seek.pressed ? seek.value : card.uzumaki.position)
            font.features: { "tnum": 1 }
            opacity: 0.75
        }
        PlasmaComponents.Slider {
            id: seek
            Layout.fillWidth: true
            enabled: !card.uzumaki.vinyl && card.status?.duration > 0
            to: card.status?.duration > 0 ? card.status.duration : 1
            stepSize: Math.min(5, to / 25) // keys and wheel; with 20 steps or fewer the slider draws tick marks
            Accessible.name: i18n("Position")
            onPressedChanged: {
                if (!pressed) {
                    card.uzumaki.act({ cmd: "seek", to: { absolute: value } });
                }
            }
            onMoved: {
                if (!pressed) {
                    card.uzumaki.act({ cmd: "seek", to: { absolute: value } });
                }
            }

            Binding on value {
                when: !seek.pressed
                value: card.uzumaki.position
                restoreMode: Binding.RestoreNone
            }
        }
        PlasmaComponents.Label {
            text: card.uzumaki.time(card.status?.duration ?? 0)
            font.features: { "tnum": 1 }
            opacity: 0.75
        }
    }
}
