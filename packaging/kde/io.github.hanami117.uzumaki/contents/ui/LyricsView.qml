// The lyrics, following the song; a click on a line goes there
import QtQuick
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.extras as PlasmaExtras

PlasmaComponents.ScrollView {
    id: page

    required property Uzumaki uzumaki

    readonly property var lyrics: uzumaki.lyrics
    readonly property list<var> lines: lyrics?.lines ?? []
    readonly property bool synced: lyrics?.status === "synced"
    readonly property var extras: lyrics?.extras ?? null

    // The last line that has begun
    readonly property int current: {
        if (!synced) {
            return -1;
        }
        let low = 0;
        let high = lines.length;
        while (low < high) {
            const middle = (low + high) >> 1;
            if (lines[middle].start <= uzumaki.position + 0.1) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        return low - 1;
    }
    // Not a binding: a new song's current line is known before the list has its rows, and a
    // ListView drops an index it has no row for
    onCurrentChanged: Qt.callLater(follow)

    function follow() {
        view.currentIndex = current;
    }

    PlasmaComponents.ScrollBar.horizontal.policy: PlasmaComponents.ScrollBar.AlwaysOff

    ListView {
        id: view

        model: page.lines.length
        clip: true
        topMargin: Kirigami.Units.smallSpacing
        bottomMargin: Kirigami.Units.largeSpacing
        leftMargin: Kirigami.Units.largeSpacing
        rightMargin: Kirigami.Units.largeSpacing
        onCountChanged: Qt.callLater(page.follow)

        // The line being sung stays a little above the middle
        highlightRangeMode: page.synced ? ListView.ApplyRange : ListView.NoHighlightRange
        preferredHighlightBegin: height * 0.35
        preferredHighlightEnd: height * 0.5
        highlightMoveDuration: Kirigami.Units.longDuration * 2

        delegate: MouseArea {
            id: entry

            required property int index
            readonly property var line: page.lines[index] ?? { text: "" }
            readonly property bool sung: index === page.current

            width: view.width - view.leftMargin - view.rightMargin
            height: words.height + Kirigami.Units.largeSpacing // no gaps: every click hits a line
            enabled: page.synced && !page.uzumaki.vinyl
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
            onClicked: page.uzumaki.act({ cmd: "seek", to: { absolute: line.start } })

            Column {
                id: words
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width
                opacity: !page.synced || entry.sung ? 1 : 0.5

                component Words: PlasmaComponents.Label {
                    width: parent.width
                    visible: text !== ""
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    horizontalAlignment: entry.line.second_voice ? Text.AlignRight : Text.AlignLeft
                }
                Words {
                    text: (page.extras?.roman_mode === "romaji" ? entry.line.roman : "") || entry.line.text || "♪"
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * 1.15
                    font.bold: entry.sung
                }
                Words {
                    text: page.extras?.roman_mode === "both" ? entry.line.roman ?? "" : ""
                    font: Kirigami.Theme.smallFont
                }
                Words {
                    text: page.extras?.show_translation ? entry.line.translation ?? "" : ""
                    font: Kirigami.Theme.smallFont
                    opacity: 0.75
                }
            }
        }

        footer: PlasmaComponents.Label {
            visible: text !== ""
            topPadding: Kirigami.Units.largeSpacing
            text: page.lyrics?.credit ?? ""
            textFormat: Text.PlainText
            font: Kirigami.Theme.smallFont
            opacity: 0.6
        }

        PlasmaExtras.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: view.count === 0 && text !== ""
            text: !page.uzumaki.song ? i18n("Nothing is playing")
                : !page.lyrics || page.lyrics.status === "loading" ? i18n("Looking for the lyrics…")
                : page.lyrics.message || i18n("No lyrics for this song")
        }
    }
}
