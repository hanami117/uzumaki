// The running Uzumaki, over D-Bus (`app/src/bus.rs`): one method takes the requests `uzu` sends,
// as JSON, and a signal says when to read the status again.
import QtQuick
import org.kde.plasma.workspace.dbus as DBus

Item {
    id: uzumaki

    visible: false

    readonly property string service: "io.github.hanami117.uzumaki"
    readonly property string objectPath: "/io/github/hanami117/uzumaki"
    readonly property string iface: "io.github.hanami117.uzumaki.Control"

    readonly property bool running: watcher.registered

    // The last status (`uzumaki_ctl::Status`), or null
    property var status: null
    readonly property var song: status?.song ?? null
    readonly property bool active: song !== null && (status.state === "playing" || status.state === "loading")
    // Vinyl mode plays whole albums: no skipping, seeking or queue
    readonly property bool vinyl: (status?.vinyl ?? null) !== null
    readonly property var record: status?.vinyl?.record ?? null

    // Seconds into the song. Counted here between two statuses, as often as `tick` says.
    property real position: 0
    property real positionRead: 0
    property real readAt: 0
    property int tick: 0 // ms; 0: nobody looks

    // What the open tab wants
    property bool wantsQueue: false
    property bool wantsLyrics: false

    // {song, index (what `jump` takes), queued, suggested}
    property list<var> upNext: []
    property var queueRev: undefined

    // `uzumaki_ctl::Reply::Lyrics`, or null
    property var lyrics: null
    property int lyricsTries: 0

    signal failed(string message)

    property int asked: 0
    property int answered: 0
    property int coverTries: 0

    onRunningChanged: running ? refresh() : clear()
    onWantsQueueChanged: readQueue()
    onWantsLyricsChanged: readLyrics()
    onTickChanged: position = positionNow()

    function clear() {
        status = null;
        position = 0;
        upNext = [];
        queueRev = undefined;
        lyrics = null;
    }

    function positionNow() {
        const passed = status?.state === "playing" ? (Date.now() - readAt) / 1000 : 0;
        const at = positionRead + passed;
        return status?.duration > 0 ? Math.min(at, status.duration) : at;
    }

    // `onReply` gets the reply (`uzumaki_ctl::Reply`) as an object; a failed call comes as an error reply too
    function request(message, onReply) {
        const reply = DBus.SessionBus.asyncCall({
            service: uzumaki.service,
            path: uzumaki.objectPath,
            iface: uzumaki.iface,
            member: "Request",
            arguments: [JSON.stringify(message)],
            signature: "(s)"
        });
        reply.finished.connect(() => {
            let answer = { reply: "error", message: i18n("Uzumaki did not answer") };
            if (!reply.isError) {
                const value = reply.value;
                answer = JSON.parse(String(value !== null && typeof value === "object" && value.value !== undefined ? value.value : value));
            }
            reply.destroy(); // otherwise every reply leaks
            if (uzumaki.running) {
                onReply(answer);
            }
        });
    }

    // Sends something to do; most of those answer with the status after it
    function act(message) {
        const number = ++asked;
        request(message, answer => {
            if (answer.reply === "status") {
                take(answer, number);
            } else if (answer.reply === "queue") {
                takeQueue(answer);
            } else if (answer.reply === "error") {
                failed(answer.message);
                refresh(); // the widget may have shown the change already
            }
        });
    }

    function refresh() {
        const number = ++asked;
        request({ cmd: "status" }, answer => {
            if (answer.reply === "status") {
                take(answer, number);
            }
        });
    }

    // Answers can overtake each other: an older one than the last taken says nothing new
    function take(answer, number) {
        if (number < answered) {
            return;
        }
        answered = number;
        const before = song?.id;
        positionRead = answer.position;
        readAt = Date.now();
        status = answer;
        position = positionNow();
        if (song?.id !== before) {
            coverTries = 0;
            lyrics = null;
            readLyrics();
        }
        readQueue();
    }

    function readQueue() {
        if (!wantsQueue || !status || status.queue_rev === queueRev) {
            return;
        }
        queueRev = status.queue_rev;
        request({ cmd: "queue" }, answer => {
            if (answer.reply === "queue") {
                takeQueue(answer);
            } else {
                queueRev = undefined;
            }
        });
    }

    function takeQueue(queue) {
        const lap = (queue.next_lap ?? []).length;
        upNext = queue.up_next.map((song, i) => ({ song: song, index: i, queued: i < queue.queued, suggested: false }))
            .concat((queue.autoplay ?? []).map((song, i) => ({ song: song, index: queue.up_next.length + lap + i, queued: false, suggested: true })));
    }

    function readLyrics() {
        lyricsTries = 0;
        if (wantsLyrics && song && lyrics?.song_id !== song.id) {
            askLyrics();
        }
    }

    function askLyrics() {
        request({ cmd: "lyrics" }, answer => {
            if (answer.reply === "error") {
                lyrics = { song_id: song?.id ?? "", status: "none", message: answer.message };
            } else if (answer.song_id === song?.id) {
                lyrics = answer;
            }
        });
    }

    // Seconds as "3:08" or "1:02:03"
    function time(seconds) {
        const pad = n => String(n).padStart(2, "0");
        const all = Math.max(0, Math.floor(seconds));
        const h = Math.floor(all / 3600);
        const m = Math.floor(all / 60) % 60;
        return h > 0 ? `${h}:${pad(m)}:${pad(all % 60)}` : `${m}:${pad(all % 60)}`;
    }

    Timer {
        interval: Math.max(50, uzumaki.tick)
        running: uzumaki.tick > 0 && uzumaki.status?.state === "playing"
        repeat: true
        onTriggered: uzumaki.position = uzumaki.positionNow()
    }

    // The cover is a file Uzumaki has only once it downloaded it, and nothing announces that
    Timer {
        interval: 1500
        running: uzumaki.song !== null && !uzumaki.status.cover && uzumaki.coverTries < 6
        repeat: true
        onTriggered: {
            ++uzumaki.coverTries;
            uzumaki.refresh();
        }
    }

    Timer {
        interval: 700
        running: uzumaki.wantsLyrics && uzumaki.lyrics?.status === "loading" && uzumaki.lyricsTries < 20
        repeat: true
        onTriggered: {
            ++uzumaki.lyricsTries;
            uzumaki.askLyrics();
        }
    }

    DBus.DBusServiceWatcher {
        id: watcher
        busType: DBus.BusType.Session
        watchedService: uzumaki.service
    }

    DBus.SignalWatcher {
        enabled: uzumaki.running
        busType: DBus.BusType.Session
        service: uzumaki.service
        path: uzumaki.objectPath
        iface: uzumaki.iface

        function dbusChanged() {
            Qt.callLater(uzumaki.refresh);
        }
    }
}
