package top.absvpn.vpn

// Состояние туннеля в процессе :vpn. Те же переходы, что в crates/abs-core/src/state.rs:
// Rust в этом процессе нет, поэтому машина повторена здесь. Меняешь переходы — поменяй
// в обоих местах и в MachineTest.kt.
//
//   off → connecting → on → off
//           ↓           ↓
//          off + ошибка  reconnecting → on
//                           ↓
//                         off + ошибка

enum class TunnelState(val wire: String) {
    OFF("off"),
    CONNECTING("connecting"),

    /** Только после настоящего запроса через туннель. */
    ON("on"),

    /** Ядро упало или сменилась сеть. Для человека выглядит как подключение, таймер идёт дальше. */
    RECONNECTING("reconnecting"),
}

enum class TunnelError(val wire: String) {
    OFFLINE("offline"),
    SERVER_DOWN("server_down"),
    OTHER_VPN("other_vpn"),
    BROKEN("broken"),
    NO_PERMISSION("no_permission"),

    /** Сеть просит войти на своей странице (Wi-Fi в кафе): ждём, пока человек войдёт. */
    PORTAL("portal"),
}

data class Status(
    val state: TunnelState = TunnelState.OFF,
    /** Начало сессии, мс. Переподключение его не сбрасывает, смена сервера — сбрасывает. */
    val since: Long? = null,
    /** id сервера: `best` или `s` + шестнадцатеричные цифры. */
    val server: String? = null,
    val error: TunnelError? = null,
    /** Растёт при каждом изменении. */
    val revision: Long = 0,
) {
    /** То же, что `Status` в abs-core: приложение разбирает эту строку как есть. */
    fun toJson(): String {
        val id = server?.takeIf { text -> text.length in 1..64 && text.all { it in 'a'..'z' || it in '0'..'9' || it == '+' } }
        return "{\"state\":\"${state.wire}\"," +
            "\"since\":${since ?: "null"}," +
            "\"server\":${if (id == null) "null" else "\"$id\""}," +
            "\"error\":${if (error == null) "null" else "\"${error.wire}\""}," +
            "\"revision\":$revision}"
    }
}

sealed class Event {
    /** Человек нажал «Подключить» или выбрал другой сервер. */
    data class Connect(val server: String?) : Event()

    /** Запрос через туннель прошёл. */
    data class Ready(val nowMs: Long) : Event()

    /** Подключиться или переподключиться не получилось. */
    data class Failed(val error: TunnelError) : Event()

    /** Ядро завершилось само или пропала сеть. */
    object CoreLost : Event()

    /**
     * Ещё не подключились, но и не сдаёмся: чего ждём, видно по ошибке (нет сети, вход в сеть).
     * null — дождались. События `Blocked` из Rust здесь нет: интернет без VPN закрывает сам Android.
     */
    data class Waiting(val error: TunnelError?) : Event()

    /** Человек нажал «Отключить». */
    object Disconnect : Event()

    /**
     * VPN уже выключен, потому что его место занял другой VPN. В Rust такого события нет:
     * на Windows чужой VPN виден до подключения.
     */
    object Taken : Event()
}

class Machine {
    var status = Status()
        private set

    /** Применяет событие. `true` — состояние изменилось. */
    fun apply(event: Event): Boolean {
        val old = status
        val next = when {
            event is Event.Connect ->
                Status(TunnelState.CONNECTING, null, event.server, null, old.revision)
            old.state == TunnelState.CONNECTING && event is Event.Ready ->
                old.copy(state = TunnelState.ON, since = event.nowMs, error = null)
            old.state == TunnelState.RECONNECTING && event is Event.Ready ->
                old.copy(state = TunnelState.ON, since = old.since ?: event.nowMs, error = null)
            (old.state == TunnelState.CONNECTING || old.state == TunnelState.RECONNECTING) && event is Event.Failed ->
                old.copy(state = TunnelState.OFF, since = null, error = event.error)
            (old.state == TunnelState.CONNECTING || old.state == TunnelState.RECONNECTING) && event is Event.Waiting -> {
                if (old.error == event.error) return false
                old.copy(error = event.error)
            }
            old.state == TunnelState.ON && event is Event.CoreLost ->
                old.copy(state = TunnelState.RECONNECTING)
            old.state == TunnelState.OFF && event is Event.Disconnect && old.error == null -> return false
            old.state == TunnelState.OFF && old.error == null && event is Event.Taken ->
                old.copy(error = TunnelError.OTHER_VPN)
            event is Event.Disconnect ->
                old.copy(state = TunnelState.OFF, since = null, error = null)
            // Опоздавшие события: запрос прошёл после «Отключить», ядро упало во время подключения.
            else -> return false
        }
        status = next.copy(revision = old.revision + 1)
        return true
    }
}
