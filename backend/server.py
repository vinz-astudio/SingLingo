import os
import json
from socketserver import ThreadingMixIn
from wsgiref.simple_server import WSGIServer, make_server, WSGIRequestHandler
from bottle import Bottle, ServerAdapter, request, response, static_file, run
from analyzer import CEFRAnalyzer
from dictionary import DictionaryService
from fetcher import MediaFetcher
from library_manager import LibraryManager

class _ThreadedWSGIServer(ThreadingMixIn, WSGIServer):
    daemon_threads = True
    allow_reuse_address = True

class _QuietHandler(WSGIRequestHandler):
    def log_message(self, format, *args):
        pass

class ThreadedWSGIRefServer(ServerAdapter):
    def run(self, handler):
        opts = {'server_class': _ThreadedWSGIServer}
        if self.quiet:
            opts['handler_class'] = _QuietHandler
        srv = make_server(self.host, self.port, handler, **opts)
        srv.serve_forever()

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MEDIA_DIR = os.path.join(BASE_DIR, "media")
FRONTEND_DIR = os.path.join(BASE_DIR, "frontend")

app = Bottle()
analyzer = CEFRAnalyzer()
dict_svc = DictionaryService(analyzer.words_db)
fetcher = MediaFetcher(MEDIA_DIR)
lib_mgr = LibraryManager(MEDIA_DIR)

def enable_cors(fn):
    def _enable_cors(*args, **kwargs):
        response.headers['Access-Control-Allow-Origin'] = '*'
        response.headers['Access-Control-Allow-Methods'] = 'GET, POST, PUT, DELETE, OPTIONS'
        response.headers['Access-Control-Allow-Headers'] = 'Origin, Accept, Content-Type, X-Requested-With'
        if request.method == 'OPTIONS':
            return {}
        return fn(*args, **kwargs)
    return _enable_cors

@app.route('/')
def index():
    resp = static_file("index.html", root=FRONTEND_DIR)
    resp.set_header('Cache-Control', 'no-store')
    return resp

@app.route('/widget')
def widget():
    resp = static_file("widget.html", root=FRONTEND_DIR)
    resp.set_header('Cache-Control', 'no-store')
    return resp

@app.route('/static/<filepath:path>')
def serve_static(filepath):
    resp = static_file(filepath, root=FRONTEND_DIR)
    resp.set_header('Cache-Control', 'no-store')
    return resp

@app.route('/media/<filename:path>')
def serve_media(filename):
    return static_file(filename, root=MEDIA_DIR)

@app.route('/api/songs', method=['GET', 'OPTIONS'])
@enable_cors
def list_songs():
    response.content_type = 'application/json'
    return json.dumps(lib_mgr.list_songs())

@app.route('/api/songs/<song_id>', method=['GET', 'OPTIONS'])
@enable_cors
def get_song(song_id):
    song = lib_mgr.get_song(song_id)
    if not song:
        response.status = 404
        return json.dumps({"error": "Song not found"})
    response.content_type = 'application/json'
    return json.dumps(song)

@app.route('/api/search', method=['POST', 'OPTIONS'])
@enable_cors
def search_tracks():
    data = request.json or {}
    query = data.get("query", "").strip()
    if not query:
        response.status = 400
        return json.dumps({"error": "Query is required"})
    results = fetcher.search_lyrics(query)
    response.content_type = 'application/json'
    return json.dumps(results)

@app.route('/api/ingest', method=['POST', 'OPTIONS'])
@enable_cors
def ingest_song():
    data = request.json or {}
    title = data.get("title", "").strip()
    artist = data.get("artist", "").strip()
    album = data.get("album", "")
    duration = data.get("duration", 0)
    synced_lyrics = data.get("synced_lyrics", "")
    plain_lyrics = data.get("plain_lyrics", "")

    if not title or not artist:
        response.status = 400
        return json.dumps({"error": "Title and Artist are required"})

    print(f"Ingesting song: {title} by {artist}...")
    lyrics_to_analyze = synced_lyrics or plain_lyrics
    analysis = analyzer.analyze_song(lyrics_to_analyze)

    # Generate a unique slug for song
    safe_name = f"{artist}_{title}".replace(" ", "_").replace("/", "_")
    audio_url = fetcher.download_audio(f"{artist} - {title}", safe_name, target_duration=duration)

    song_id = lib_mgr.add_song(
        title=title,
        artist=artist,
        album=album,
        duration=duration,
        raw_lyrics=lyrics_to_analyze,
        analysis=analysis,
        audio_url=audio_url
    )

    response.content_type = 'application/json'
    return json.dumps({
        "success": True,
        "song_id": song_id,
        "audio_url": audio_url,
        "metrics": analysis["metrics"]
    })

@app.route('/api/vocab', method=['GET', 'OPTIONS'])
@enable_cors
def get_vocab():
    response.content_type = 'application/json'
    return json.dumps(lib_mgr.list_vocab())

@app.route('/api/vocab', method=['POST', 'OPTIONS'])
@enable_cors
def add_vocab():
    data = request.json or {}
    word = data.get("word")
    lemma = data.get("lemma") or word
    cefr = data.get("cefr", "C1")
    definition = data.get("definition", "")
    phonetic = data.get("phonetic", "")
    context_sentence = data.get("context_sentence", "")
    song_title = data.get("song_title", "")
    timestamp = data.get("timestamp", 0)

    if not word:
        response.status = 400
        return json.dumps({"error": "Word is required"})

    saved = lib_mgr.add_vocab(word, lemma, cefr, definition, phonetic, context_sentence, song_title, timestamp)
    response.content_type = 'application/json'
    return json.dumps(saved)

@app.route('/api/vocab/<lemma>', method=['DELETE', 'OPTIONS'])
@enable_cors
def delete_vocab(lemma):
    success = lib_mgr.remove_vocab(lemma)
    response.content_type = 'application/json'
    return json.dumps({"success": success})

@app.route('/api/vocab/export', method=['GET'])
def export_vocab():
    tsv_content = lib_mgr.export_anki_csv()
    response.headers['Content-Type'] = 'text/tab-separated-values; charset=utf-8'
    response.headers['Content-Disposition'] = 'attachment; filename="song_english_vocab.tsv"'
    return tsv_content

@app.route('/api/define/<word>', method=['GET', 'OPTIONS'])
@enable_cors
def define_word(word):
    lemma = request.query.get("lemma", "").strip()
    entry = dict_svc.lookup(word, lemma or None)
    response.content_type = 'application/json'
    if not entry:
        return json.dumps({"found": False, "word": word})
    return json.dumps({"found": True, **entry})

@app.route('/api/launch-widget', method=['POST', 'OPTIONS'])
@enable_cors
def launch_widget():
    import sys
    import subprocess
    widget_script = os.path.join(BASE_DIR, "run_widget.py")
    py_exe = sys.executable
    pyw_exe = py_exe.replace("python.exe", "pythonw.exe")
    exe = pyw_exe if os.path.exists(pyw_exe) else py_exe
    subprocess.Popen([exe, widget_script], cwd=BASE_DIR)
    response.content_type = 'application/json'
    return json.dumps({"success": True})

if __name__ == '__main__':
    print("Starting SongEnglish server on http://localhost:8080 ...")
    run(app, server=ThreadedWSGIRefServer, host='127.0.0.1', port=8080, reloader=False)
