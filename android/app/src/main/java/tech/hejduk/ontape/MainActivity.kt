package tech.hejduk.ontape

import android.Manifest
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.MediaStore.Audio.Media
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import ontape.core.DeckState
import ontape.core.Direction
import ontape.core.ImportTrack
import ontape.core.OnTape
import ontape.core.RecordedTape
import ontape.core.TapeSummary
import tech.hejduk.ontape.ui.theme.OnTapeTheme

class MainActivity : ComponentActivity() {
    private val onTape get() = app.onTape
    private val deck get() = app.deck

    private val askNotifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) {}
    private var askedForNotifications = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        app.startupFailure?.let { failure ->
            setContent { OnTapeTheme { LibraryProblem(describe(failure)) } }
            return
        }
        setContent {
            OnTapeTheme {
                val snackbar = remember { SnackbarHostState() }
                // Outlives the screens, so a pending "Undo" isn't lost when switching.
                val scope = rememberCoroutineScope()
                var importing by remember { mutableStateOf(false) }
                BackHandler(importing) { importing = false }
                // The playback notification only matters once a tape turns.
                LaunchedEffect(deck.moving) { if (deck.moving) askForNotifications() }
                Scaffold(
                    topBar = { TopBar(importing, onImport = { importing = true }, onBack = { importing = false }) },
                    bottomBar = { DeckBar(deck) },
                    snackbarHost = { SnackbarHost(snackbar) },
                ) { padding ->
                    Column(Modifier.padding(padding)) {
                        if (importing) {
                            ImportScreen(onTape) { message ->
                                importing = false
                                scope.launch { snackbar.showSnackbar(message) }
                            }
                        } else {
                            ShelfScreen(onTape, deck, snackbar, scope)
                        }
                    }
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        app.uiVisible = true
    }

    override fun onStop() {
        app.uiVisible = false
        super.onStop()
    }

    private fun askForNotifications() {
        if (askedForNotifications || Build.VERSION.SDK_INT < 33) return
        askedForNotifications = true
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TopBar(importing: Boolean, onImport: () -> Unit, onBack: () -> Unit) {
    TopAppBar(
        title = { Text(if (importing) "Record an album" else "OnTape") },
        navigationIcon = {
            if (importing) IconButton(onBack) { Icon(painterResource(R.drawable.ic_back), "Back") }
        },
        actions = {
            if (!importing) IconButton(onImport) {
                Icon(painterResource(R.drawable.ic_add), "Record an album")
            }
        },
    )
}

@Composable
fun DeckBar(deck: Deck) {
    val tape = deck.status.tape ?: return
    val state = when (val s = deck.status.state) {
        DeckState.Playing -> "Playing"
        is DeckState.Winding -> if (s.direction == Direction.FORWARD) "Fast-forwarding" else "Rewinding"
        is DeckState.Cueing -> "Cueing"
        else -> "Stopped"
    }
    Surface(tonalElevation = 3.dp) {
        Column(
            Modifier.fillMaxWidth().navigationBarsPadding()
                .padding(horizontal = 16.dp, vertical = 8.dp)
        ) {
            Text(deck.title.orEmpty(), style = MaterialTheme.typography.titleMedium, maxLines = 1)
            Text("$state · Side ${tape.facing} · ${time(tape.positionMs)} / ${time(tape.sideLenMs)}")
            Text(
                deck.message ?: deck.song.orEmpty(),
                style = MaterialTheme.typography.bodySmall,
                maxLines = 1
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                TextButton(deck::rewind) { Text("◀◀") }
                TextButton(deck::stop) { Text("■") }
                TextButton(deck::play) { Text("▶") }
                TextButton(deck::fastForward) { Text("▶▶") }
                TextButton(deck::flip) { Text("Flip") }
                TextButton(deck::eject) { Text("Eject") }
            }
        }
    }
}

fun time(ms: ULong): String {
    val s = (ms / 1000u).toLong()
    return "%d:%02d".format(s / 60, s % 60)
}

@Composable
fun ShelfScreen(onTape: OnTape, deck: Deck, snackbar: SnackbarHostState, scope: CoroutineScope) {
    val inDeck = deck.status.tape
    val app = LocalContext.current.app
    var tapes by remember { mutableStateOf<List<TapeSummary>?>(null) }
    LaunchedEffect(inDeck?.id, deck.status.state, app.deletions) {
        tapes = withContext(Dispatchers.IO) { runCatching { onTape.listTapes() }.getOrDefault(emptyList()) }
    }
    val shelf = tapes?.filter { it.id !in app.binned } ?: return
    if (shelf.isEmpty()) {
        Hint("No tapes yet.\nTap + to record an album onto tape.")
        return
    }

    fun throwAway(tape: TapeSummary) {
        app.throwAway(tape.id)
        scope.launch {
            val result = snackbar.showSnackbar(
                "Threw away “${tape.title}”",
                actionLabel = "Undo",
                duration = SnackbarDuration.Short,
            )
            if (result == SnackbarResult.ActionPerformed) app.undoThrowAway(tape.id) else app.deleteNow(tape.id)
        }
    }

    LazyColumn {
        if (inDeck == null) item { Hint("Tap a tape to play it.") }
        items(shelf, key = { it.id }) { tape ->
            val loaded = inDeck?.takeIf { it.id == tape.id }
            val side = loaded?.facing ?: tape.facing
            val position = loaded?.positionMs ?: tape.positionMs
            ListItem(
                supportingContent = { Text("${tape.cassette.name} · side $side · ${time(position)}") },
                trailingContent = {
                    if (loaded == null) {
                        IconButton({ throwAway(tape) }) {
                            Icon(painterResource(R.drawable.ic_delete), "Throw away")
                        }
                    }
                },
                colors = if (loaded != null) {
                    ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.secondaryContainer)
                } else {
                    ListItemDefaults.colors()
                },
                modifier = Modifier.clickable { deck.load(tape.id) },
            ) {
                Text(tape.title, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
fun LibraryProblem(reason: String) {
    Scaffold { padding ->
        Column(
            Modifier.padding(padding).padding(32.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text("OnTape can't open its library", style = MaterialTheme.typography.headlineSmall)
            Text(reason, color = MaterialTheme.colorScheme.error)
        }
    }
}

@Composable
fun Hint(text: String) {
    Box(Modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
        Text(text, textAlign = TextAlign.Center, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** The answer to the music permission: not known yet, yes or no. */
private enum class Access { ASKING, GRANTED, DENIED }

@Composable
fun ImportScreen(onTape: OnTape, onDone: (message: String) -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val audio = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_AUDIO else Manifest.permission.READ_EXTERNAL_STORAGE
    var access by remember {
        val granted = ContextCompat.checkSelfPermission(ctx, audio) == PackageManager.PERMISSION_GRANTED
        mutableStateOf(if (granted) Access.GRANTED else Access.ASKING)
    }
    var albums by remember { mutableStateOf(emptyList<Album>()) }
    var query by remember { mutableStateOf("") }
    var recording by remember { mutableStateOf<String?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        access = if (granted) Access.GRANTED else Access.DENIED
    }
    LaunchedEffect(access) {
        when (access) {
            Access.ASKING -> permission.launch(audio)
            Access.GRANTED -> albums = withContext(Dispatchers.IO) { queryAlbums(ctx.contentResolver) }
            Access.DENIED -> {}
        }
    }

    if (access == Access.DENIED) {
        Column(Modifier.fillMaxWidth().padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                "OnTape needs to see your music to record albums onto tape.",
                textAlign = TextAlign.Center,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button({ permission.launch(audio) }, Modifier.padding(top = 16.dp)) { Text("Grant access") }
            // Once refused for good, Android only lets the user allow it in settings.
            TextButton({
                ctx.startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", ctx.packageName, null))
                )
            }) { Text("Open settings") }
        }
        return
    }

    OutlinedTextField(
        query, { query = it },
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        placeholder = { Text("Search albums") },
        leadingIcon = { Icon(painterResource(R.drawable.ic_search), null) },
        singleLine = true,
    )
    recording?.let {
        LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 16.dp))
        Text("Recording $it...", Modifier.padding(16.dp, 8.dp), style = MaterialTheme.typography.bodyMedium)
    }
    problem?.let {
        Text(it, Modifier.padding(16.dp, 8.dp), color = MaterialTheme.colorScheme.error)
    }
    LazyColumn {
        items(albums.filter { "${it.title} ${it.artist}".contains(query, ignoreCase = true) }) { album ->
            ListItem(
                supportingContent = { Text("${album.artist} · ${album.songs.size} songs") },
                modifier = Modifier.clickable(enabled = recording == null) {
                    recording = album.title
                    problem = null
                    scope.launch {
                        runCatching {
                            withContext(Dispatchers.IO) { onTape.importTracks(album.title, album.songs) }
                        }.onSuccess { onDone(recordedMessage(album.title, it)) }.onFailure { problem = describe(it) }
                        recording = null
                    }
                },
            ) {
                Text(album.title)
            }
        }
    }
}

/** Same wording as the desktop app. */
fun recordedMessage(title: String, tapes: List<RecordedTape>): String = when (tapes.size) {
    1 -> "Recorded “$title” on a ${tapes[0].cassette.name}"
    else -> "Recorded “$title” on ${tapes.size} tapes"
}

data class Album(val title: String, val artist: String, val songs: MutableList<ImportTrack> = mutableListOf())

@Suppress("DEPRECATION")
fun queryAlbums(resolver: ContentResolver): List<Album> {
    val albums = LinkedHashMap<Long, Album>()
    val columns = arrayOf(Media.ALBUM_ID, Media.ALBUM, Media.ARTIST, Media.TITLE, Media.DATA)
    resolver.query(Media.EXTERNAL_CONTENT_URI, columns, "${Media.IS_MUSIC} != 0", null, Media.TRACK)?.use { c ->
        while (c.moveToNext()) {
            val path: String = c.getString(4) ?: continue
            val album = albums.getOrPut(c.getLong(0)) { Album(c.getString(1).orEmpty(), c.getString(2).orEmpty()) }
            album.songs += ImportTrack(path = path, title = c.getString(3))
        }
    }
    return albums.values.sortedBy { it.title.lowercase() }
}
