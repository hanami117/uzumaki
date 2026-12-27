import QtQuick
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.plasmoid

PlasmoidItem {
    id: root

    // Takes no panel space while Uzumaki is closed. Not a binding, because Plasma writes the
    // status itself whenever the popup opens or closes, which would break it.
    function updateStatus() {
        Plasmoid.status = backend.running ? PlasmaCore.Types.ActiveStatus : PlasmaCore.Types.HiddenStatus;
    }
    Component.onCompleted: updateStatus()
    onExpandedChanged: {
        if (root.expanded) {
            backend.refresh();
        } else {
            Qt.callLater(updateStatus);
        }
    }

    Plasmoid.icon: "io.github.hanami117.uzumaki"

    toolTipMainText: backend.song ? backend.song.title : "Uzumaki"
    toolTipSubText: {
        const song = backend.song;
        if (!song) {
            return i18n("Nothing is playing");
        }
        const from = [song.artist, song.album].filter(Boolean).join(" — ");
        return `${from}\n${i18n("Volume %1%", Math.round(backend.status.volume * 100))}`;
    }

    Plasmoid.contextualActions: [
        PlasmaCore.Action {
            text: i18n("Open Uzumaki")
            icon.name: "io.github.hanami117.uzumaki"
            enabled: backend.running
            onTriggered: backend.act({ cmd: "show" })
        },
        PlasmaCore.Action {
            text: backend.active ? i18n("Pause") : i18n("Play")
            icon.name: backend.active ? "media-playback-pause" : "media-playback-start"
            enabled: backend.song !== null
            onTriggered: backend.act({ cmd: "toggle" })
        },
        PlasmaCore.Action {
            text: i18n("Quit Uzumaki")
            icon.name: "application-exit"
            enabled: backend.running
            onTriggered: backend.act({ cmd: "quit" })
        }
    ]

    Uzumaki {
        id: backend
        onRunningChanged: {
            if (!running) {
                root.expanded = false;
            }
            Qt.callLater(root.updateStatus);
        }
    }

    compactRepresentation: PanelLine {
        applet: root
        uzumaki: backend
    }

    fullRepresentation: Details {
        applet: root
        uzumaki: backend
    }
}
