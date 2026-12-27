// The cover from Uzumaki's own cache, or a note until Uzumaki has it
import QtQuick
import org.kde.kirigami as Kirigami

Kirigami.ShadowedImage {
    id: cover

    property string path: ""

    radius: Kirigami.Units.cornerRadius
    color: Qt.alpha(Kirigami.Theme.highlightColor, 0.2)
    source: path !== "" ? "file://" + path.split("/").map(encodeURIComponent).join("/") : ""
    sourceSize.width: width * 2
    sourceSize.height: height * 2
    fillMode: Image.PreserveAspectCrop
    asynchronous: true

    Kirigami.Icon {
        anchors.centerIn: parent
        width: Math.round(parent.width * 0.5)
        height: width
        visible: cover.status !== Image.Ready
        source: "emblem-music-symbolic"
        opacity: 0.6
    }
}
