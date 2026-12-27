// A song of Up Next: a click plays it, the cross takes it out
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents

PlasmaComponents.ItemDelegate {
    id: row

    required property var entry // of `Uzumaki.upNext`
    required property Uzumaki uzumaki
    property string heading: ""

    readonly property var song: entry?.song ?? null

    topPadding: heading !== "" ? title.y + title.height + Kirigami.Units.smallSpacing : Kirigami.Units.smallSpacing
    bottomPadding: Kirigami.Units.smallSpacing
    enabled: song?.playable === true && !uzumaki.vinyl
    text: song?.title ?? ""
    onClicked: uzumaki.act({ cmd: "jump", index: entry.index, id: song.id })

    PlasmaComponents.Label {
        id: title
        x: row.leftPadding
        y: Kirigami.Units.largeSpacing
        visible: row.heading !== ""
        text: row.heading
        font: Kirigami.Theme.smallFont
        opacity: 0.75
    }

    contentItem: RowLayout {
        spacing: Kirigami.Units.smallSpacing

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 0

            PlasmaComponents.Label {
                Layout.fillWidth: true
                text: row.text
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }
            PlasmaComponents.Label {
                Layout.fillWidth: true
                text: row.song?.artist ?? ""
                textFormat: Text.PlainText
                elide: Text.ElideRight
                font: Kirigami.Theme.smallFont
                opacity: 0.75
            }
        }
        PlasmaComponents.Label {
            visible: row.song?.duration > 0
            text: row.uzumaki.time(row.song?.duration ?? 0)
            font.features: { "tnum": 1 }
            opacity: 0.6
        }
        PlasmaComponents.ToolButton {
            id: remove
            // Always takes its place, so the times stay in line
            opacity: row.entry?.suggested || row.uzumaki.vinyl ? 0 : row.hovered || hovered || activeFocus ? 1 : 0.35
            enabled: !row.entry?.suggested
            icon.name: "edit-delete-remove"
            text: i18n("Remove from Up Next")
            display: PlasmaComponents.AbstractButton.IconOnly
            onClicked: row.uzumaki.act({ cmd: "remove", indices: [row.entry.index], ids: [row.song.id] })
            PlasmaComponents.ToolTip {
                text: remove.text
            }
        }
    }
}
