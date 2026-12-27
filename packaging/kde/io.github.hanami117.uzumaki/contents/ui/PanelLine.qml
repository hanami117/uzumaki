// What sits in the panel: the cover, the song and the buttons; only the icon with nothing on
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.plasmoid

MouseArea {
    id: line

    required property PlasmoidItem applet
    required property Uzumaki uzumaki

    readonly property bool vertical: Plasmoid.formFactor === PlasmaCore.Types.Vertical
    readonly property var song: uzumaki.song
    property bool wasExpanded: false
    property int scrolled: 0

    Layout.minimumWidth: vertical ? 0 : content.implicitWidth + 2 * Kirigami.Units.smallSpacing
    Layout.maximumWidth: vertical ? Infinity : Layout.minimumWidth
    Layout.minimumHeight: vertical ? width : 0
    Layout.maximumHeight: vertical ? width : Infinity

    acceptedButtons: Qt.LeftButton | Qt.MiddleButton
    activeFocusOnTab: true

    Accessible.role: Accessible.Button
    Accessible.name: applet.toolTipMainText
    Accessible.description: applet.toolTipSubText
    Accessible.onPressAction: toggle()
    Keys.onReturnPressed: toggle()
    Keys.onEnterPressed: toggle()
    Keys.onSpacePressed: toggle()

    function toggle() {
        applet.expanded = !applet.expanded;
    }

    // Pressing outside the popup already closes it, so remember how it was
    onPressed: wasExpanded = applet.expanded
    onClicked: mouse => {
        if (mouse.button === Qt.LeftButton) {
            applet.expanded = !wasExpanded;
        } else {
            applet.expanded = false;
            uzumaki.act({ cmd: "show" });
        }
    }
    // A notch is 5% of volume; touchpads send many small steps
    onWheel: wheel => {
        scrolled += wheel.angleDelta.y * (wheel.inverted ? -1 : 1);
        const notches = Math.trunc(scrolled / 120);
        if (notches !== 0) {
            scrolled -= notches * 120;
            uzumaki.act({ cmd: "volume", to: { change: notches * 0.05 } });
        }
    }

    component Control: PlasmaComponents.ToolButton {
        // No ToolTip: inside a panel it opens over the button and takes its clicks
        required property var message

        Layout.preferredWidth: Kirigami.Units.iconSizes.small + 2 * Kirigami.Units.smallSpacing
        Layout.preferredHeight: Layout.preferredWidth
        display: PlasmaComponents.AbstractButton.IconOnly
        icon.width: Kirigami.Units.iconSizes.small
        icon.height: Kirigami.Units.iconSizes.small
        onClicked: line.uzumaki.act(message)
    }

    RowLayout {
        id: content

        anchors.centerIn: parent
        spacing: Kirigami.Units.smallSpacing

        Kirigami.Icon {
            Layout.preferredWidth: Kirigami.Units.iconSizes.small
            Layout.preferredHeight: Kirigami.Units.iconSizes.small
            visible: !line.song
            source: "io.github.hanami117.uzumaki"
        }
        Cover {
            Layout.preferredWidth: Kirigami.Units.iconSizes.small + Kirigami.Units.smallSpacing
            Layout.preferredHeight: Layout.preferredWidth
            visible: line.song !== null
            path: line.uzumaki.status?.cover ?? ""
        }
        PlasmaComponents.Label {
            Layout.maximumWidth: Kirigami.Units.gridUnit * 13
            visible: line.song !== null && !line.vertical
            text: line.song ? [line.song.title, line.song.artist].filter(Boolean).join(" · ") : ""
            textFormat: Text.PlainText
            elide: Text.ElideRight
            opacity: line.uzumaki.active ? 1 : 0.7
        }
        RowLayout {
            visible: line.song !== null && !line.vertical
            spacing: 0

            Control {
                visible: !line.uzumaki.vinyl
                icon.name: "media-skip-backward"
                text: i18n("Previous")
                message: ({ cmd: "prev" })
            }
            Control {
                icon.name: line.uzumaki.active ? "media-playback-pause" : "media-playback-start"
                text: line.uzumaki.record?.over ? i18n("Turn the record over") : line.uzumaki.active ? i18n("Pause") : i18n("Play")
                message: ({ cmd: "toggle" })
            }
            Control {
                visible: !line.uzumaki.vinyl
                icon.name: "media-skip-forward"
                text: i18n("Next")
                message: ({ cmd: "next" })
            }
        }
    }
}
