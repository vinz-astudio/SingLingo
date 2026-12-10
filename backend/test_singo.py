import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import Mock, patch

from ai_worker import capability, explain_guided, handle_chat, parse_chat_output, requested_song_count
from cli_ingest import find_track, main
from library_manager import LibraryManager


class ChatProtocolTest(unittest.TestCase):
    def test_rejects_invalid_and_multiple_tool_requests(self):
        good_call = '<tool_call>{"name":"add_songs","arguments":{"selection":[2]}}</tool_call>'
        self.assertTrue(parse_chat_output(good_call, True)["ok"])
        for invalid in (
            good_call,
            good_call + good_call,
            '<tool_call>{"name":"shell","arguments":{}}</tool_call>',
            '<tool_call>{"name":"find_song","arguments":{}}</tool_call>',
            '<tool_call>{"name":"find_song","arguments":{"query":"x","other":1}}</tool_call>',
            '<tool_call>{"name":"add_songs","arguments":"all"}</tool_call>',
            '<tool_call>{"name":"add_songs","arguments":',
        ):
            self.assertFalse(parse_chat_output(invalid, invalid != good_call)["ok"])

    def test_generated_prose_cannot_report_a_completed_import(self):
        result = parse_chat_output("好的，已将以下歌曲加入歌库：Someone Like You", False)
        self.assertIn("这轮没有执行曲库操作", result["reply"])

    def test_recommendation_quantity_has_a_bilingual_fallback(self):
        self.assertEqual(requested_song_count("我想听 B1 的两首慢民谣"), 2)
        self.assertEqual(requested_song_count("One slow folk song at B1, please"), 1)
        self.assertEqual(requested_song_count("给我 12 首"), 5)
        self.assertIsNone(requested_song_count("可以推荐几首 B1 的歌吗？"))

    @patch("ai_worker.generate_reply", return_value="这是文字说明。")
    def test_existing_client_without_tool_protocol_still_receives_text(self, generate):
        result = handle_chat({"query": "解释这句话"})
        self.assertEqual(result["reply"], "这是文字说明。")
        self.assertEqual(generate.call_count, 1)

    @patch("ai_worker.generate_reply", return_value="这是比喻。")
    def test_chat_grounding_single_pass_keeps_current_line_reference_and_candidates(self, generate):
        result = handle_chat({
            "query": "这里是什么意思？", "song": "Example Song", "line": "You are my light",
            "reference": "light 可以表示希望", "library": "1. Example Song — Artist (B1)",
            "level": "B1", "candidates": ["Artist - Track"],
            "history": [{"question": "我想学这句", "answer": "可以\n\nAI 生成 · 来源"}],
        }, allow_tools=True)
        self.assertTrue(result["ok"])
        self.assertEqual(result["reply"], "这是比喻。")
        generate.assert_called_once()
        prompt = "\n".join(generate.call_args.args)
        for value in ("Example Song", "You are my light", "light 可以表示希望", "B1", "1. Artist - Track"):
            self.assertIn(value, prompt)
        self.assertEqual(generate.call_args.kwargs["history"][-1]["content"], "可以")

    @patch("ai_worker.generate_reply", side_effect=RuntimeError("HTTP 503 (gemini-3.5-flash-lite)"))
    def test_api_error_is_surfaced_honestly_instead_of_fake_candidate_clarification(self, generate):
        result = handle_chat({
            "query": "帮我听整首歌重新打歌词时间轴",
            "candidates": ["Richard Marx - Right Here Waiting"],
        }, allow_tools=True)
        self.assertFalse(result["ok"])
        self.assertIn("503", result["error"])
        self.assertNotIn("reply", result)

    @patch("ai_worker.generate_reply", return_value='<tool_call>{"name":"align_song_media","arguments":{"query":"Right Here Waiting","mode":"replace_lyrics"}}</tool_call>')
    def test_align_song_media_accepts_named_library_song_and_clamps_unsolicited_replacement(self, generate):
        explicit = handle_chat({
            "query": "当前歌库里的这首Right Here Waiting的歌词与歌曲并不匹配，应该要换新的歌词",
            "song": "Vance Joy - Riptide",
            "library": "1. Riptide — Vance Joy (B2)；2. Right Here Waiting — Richard Marx (B1, 歌词时长212s)",
        }, allow_tools=True)
        self.assertTrue(explicit["ok"])
        self.assertEqual(explicit["action"], {
            "name": "align_song_media",
            "arguments": {"query": "Right Here Waiting", "mode": "replace_lyrics"},
        })
        report_only = handle_chat({
            "query": "Right Here Waiting的歌词与歌曲不搭",
            "song": "Vance Joy - Riptide",
            "library": "1. Riptide — Vance Joy (B2)；2. Right Here Waiting — Richard Marx (B1, 歌词时长212s)",
        }, allow_tools=True)
        self.assertTrue(report_only["ok"])
        self.assertEqual(report_only["action"], {
            "name": "align_song_media",
            "arguments": {"query": "Right Here Waiting", "mode": "smart"},
        })

    @patch("ai_worker.generate_reply", return_value='<tool_call>{"name":"library_status","arguments":{}}</tool_call>')
    def test_library_status_strips_hallucinated_song_and_allows_full_library_check(self, generate):
        followup = {"query": "那现在怎么样了？"}
        result = handle_chat({**followup, "candidates": ["Artist - Track"]}, allow_tools=True)
        self.assertEqual(result["action"]["name"], "library_status")
        without_target = handle_chat(followup, allow_tools=True)
        self.assertEqual(without_target["action"]["name"], "library_status")

    def test_generated_teaching_cannot_invent_library_access_limits(self):
        for reply in ("我无法为您添加歌曲到歌单。", "I don't have access to your library."):
            self.assertTrue(parse_chat_output(reply, False)["app_reply"])


class AiCapabilityTest(unittest.TestCase):
    @patch("ai_worker.PROVIDER", "advanced")
    @patch("ai_worker.capability", return_value="conversation")
    @patch("ai_worker.generate_reply")
    def test_guided_explanation_requires_translation_vocabulary_and_grammar(self, generate, ready):
        line = "I heard that you settled down."
        generate.return_value = "settled down 意思是安定下来。"
        self.assertFalse(explain_guided({"line": line})["ok"])
        generate.return_value = json.dumps({
            "translation": "我听说你已经安定下来了。",
            "vocabulary": {"settled down": "在这里指过上稳定生活。"},
            "structure": "heard 后接 that 引导的宾语从句。",
        })
        reply = explain_guided({"line": line})["reply"]
        self.assertIn("整句意思：我听说你已经安定下来了。", reply)
        self.assertIn("词语与搭配\n• settled down：在这里指过上稳定生活。", reply)
        self.assertIn("句子结构：heard 后接 that 引导的宾语从句。", reply)
        self.assertEqual(generate.call_args.args[1], line)

    @patch("ai_worker.importlib.util.find_spec", return_value=True)
    @patch("ai_worker.compact_model_installed", return_value=True)
    def test_only_advanced_local_provider_enables_conversation(self, compact, dependency):
        with patch("ai_worker.PROVIDER", "legacy"):
            self.assertEqual(capability(), "none")
        with patch("ai_worker.PROVIDER", "advanced"):
            self.assertEqual(capability(), "conversation")
            compact.return_value = False
            self.assertEqual(capability(), "none")

    @patch("ai_worker.PROVIDER", "api")
    @patch("ai_worker.build_opener")
    def test_api_uses_only_the_current_lyric_and_requires_configuration(self, opener):
        with patch.dict("os.environ", {}, clear=True):
            self.assertEqual(capability(), "none")
            self.assertFalse(explain_guided({"line": "You are my light"})["ok"])
            opener.assert_not_called()
        with patch.dict("os.environ", {
            "SINGO_API_URL": "https://example.invalid/v1/chat/completions",
            "SINGO_API_MODEL": "test-model",
            "SINGO_API_KEY": "test-secret",
        }, clear=True):
            self.assertEqual(capability(), "conversation")
            response = opener.return_value.open.return_value.__enter__.return_value
            content = json.dumps({
                "translation": "你是我的光。",
                "vocabulary": "light 用作比喻。",
                "structure": "You are 是主语和系动词。",
            })
            response.read.return_value = json.dumps({"choices": [{"message": {"content": content}}]}).encode()
            reply = explain_guided({"line": "You are my light", "history": ["private history"]})
            self.assertIn("整句意思：你是我的光。", reply["reply"])
            request = opener.return_value.open.call_args.args[0]
            payload = json.loads(request.data)
            self.assertEqual(payload["messages"][-1]["content"], "You are my light")
            self.assertNotIn("private history", request.data.decode())
            self.assertNotIn("test-secret", request.data.decode())
            self.assertNotIn("tools", payload)
            self.assertEqual(request.get_header("Authorization"), "Bearer test-secret")

    @patch("ai_worker.PROVIDER", "advanced")
    @patch("ai_worker.capability", return_value="conversation")
    @patch("ai_worker.generate_reply", return_value="")
    def test_guided_explanation_uses_distinct_teaching_instructions_by_level(self, generate, ready):
        explain_guided({"line": "I held back.", "level": "A2"})
        self.assertIn("短句拆开讲", generate.call_args.args[0])
        explain_guided({"line": "I held back.", "level": "B2"})
        self.assertIn("言外之意", generate.call_args.args[0])


class SearchTest(unittest.TestCase):
    @patch("cli_ingest.MediaFetcher")
    def test_network_failure_has_a_structured_reply_and_diagnostics_on_stderr(self, fetcher):
        fetcher.return_value.search_lyrics.side_effect = TimeoutError("fixture network timeout")
        for flag in ("--search-only", "--no-ai"):
            output, diagnostics = StringIO(), StringIO()
            with patch.object(sys, "argv", ["cli_ingest.py", flag, "Artist - Song"]), (
                redirect_stdout(output)
            ), redirect_stderr(diagnostics):
                main()
            self.assertEqual(json.loads(output.getvalue())["code"], "lyrics_service")
            self.assertIn("fixture network timeout", diagnostics.getvalue())

    @patch("cli_ingest.CEFRAnalyzer", side_effect=OSError("[E050] fixture model missing"))
    @patch("cli_ingest.MediaFetcher")
    def test_missing_analysis_model_produces_actionable_json(self, fetcher, analyzer):
        fetcher.return_value.search_lyrics.return_value = [{
            "artist_name": "Artist", "track_name": "Song", "plain_lyrics": "Example line",
        }]
        output, diagnostics = StringIO(), StringIO()
        with patch.object(sys, "argv", ["cli_ingest.py", "--no-ai", "Artist - Song"]), (
            redirect_stdout(output)
        ), redirect_stderr(diagnostics):
            main()
        reply = json.loads(output.getvalue())
        self.assertEqual(reply["code"], "analysis_setup")
        self.assertIn("setup_env.bat", reply["error"])
        self.assertIn("fixture model missing", diagnostics.getvalue())
        fetcher.return_value.download_audio.assert_not_called()

    def test_exact_import_does_not_select_another_artist(self):
        fetcher = Mock()
        fetcher.search_lyrics.return_value = [
            {"artist_name": "Another Artist", "track_name": "Perfect", "synced_lyrics": "yes"},
            {"artist_name": "Ed Sheeran", "track_name": "Perfect", "synced_lyrics": None},
            {"artist_name": "Ed Sheeran", "track_name": "Perfect", "synced_lyrics": "yes"},
        ]
        self.assertIs(find_track(fetcher, "Ed Sheeran - Perfect"), fetcher.search_lyrics.return_value[-1])
        self.assertIsNone(find_track(fetcher, "Other Artist - Perfect"))

    @patch("cli_ingest.LibraryManager")
    @patch("cli_ingest.CEFRAnalyzer")
    @patch("cli_ingest.MediaFetcher")
    def test_search_only_returns_distinct_tracks_and_never_imports(self, fetcher, analyzer, library):
        fetcher.return_value.search_lyrics.return_value = [
            {"artist_name": "Artist", "track_name": "Artist - Song", "has_synced": True},
            {"artist_name": "Artist", "track_name": "Song"},
            {"artist_name": "artist", "track_name": "song"},
        ]
        output = StringIO()
        def search(*args, **kwargs):
            print("Search progress")
            return fetcher.return_value.search_lyrics.return_value
        fetcher.return_value.search_lyrics.side_effect = search
        diagnostics = StringIO()
        with patch.object(sys, "argv", ["cli_ingest.py", "--search-only", "Song"]), (
            redirect_stdout(output)
        ), redirect_stderr(diagnostics):
            main()
        self.assertEqual(json.loads(output.getvalue())["matches"], ["Artist - Song", "Artist - Artist - Song"])
        self.assertIn("Search progress", diagnostics.getvalue())
        fetcher.return_value.download_audio.assert_not_called()
        analyzer.assert_not_called()
        library.assert_not_called()


class LibraryTest(unittest.TestCase):
    @patch("cli_ingest.CEFRAnalyzer")
    @patch("cli_ingest.MediaFetcher")
    def test_cli_reports_saved_lyrics_when_audio_is_unavailable(self, fetcher, analyzer):
        fetcher.return_value.search_lyrics.return_value = [{
            "artist_name": "Artist", "track_name": "Song", "plain_lyrics": "Example line",
        }]
        fetcher.return_value.download_audio.return_value = None
        analyzer.return_value.analyze_song.return_value = {"lines": []}
        output = StringIO()
        with tempfile.TemporaryDirectory() as folder:
            with patch("cli_ingest.MEDIA_DIR", folder), patch.object(
                sys, "argv", ["cli_ingest.py", "--no-ai", "Artist - Song"],
            ), redirect_stdout(output):
                main()
            result = json.loads(output.getvalue())
            self.assertTrue(result["ok"])
            song = LibraryManager(folder).get_song(result["song_id"])
            self.assertEqual(song["raw_lyrics"], "Example line")
            self.assertIsNone(song["audio_url"])

    def test_interrupted_write_does_not_erase_existing_library(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "library.json"
            original = {"known": {"title": "Saved Song"}}
            path.write_text(json.dumps(original), encoding="utf-8")
            library = LibraryManager(directory)
            with patch("library_manager.json.dump", side_effect=OSError("test write failure")):
                with self.assertRaises(OSError):
                    library.add_song("New Song", "Artist", "Single", 5, "line", {}, None)
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), original)
            self.assertEqual(list(Path(directory).iterdir()), [path])

    def test_cefr_analyzer_works_without_spacy_installed(self):
        from analyzer import CEFRAnalyzer
        analyzer = CEFRAnalyzer(use_spacy=False)
        res = analyzer.analyze_song("[00:45.51] Oceans apart, day after day\n[00:52.10] And I slowly go insane", use_ai=False)
        self.assertEqual(len(res["lines"]), 2)
        self.assertAlmostEqual(res["lines"][0]["time"], 45.51)
        self.assertTrue(any(t["lemma"] == "ocean" for t in res["lines"][0]["tokens"] if t["type"] == "word"))

    def test_clean_core_blocks_online_provider_without_plus_pack(self):
        import fetcher as fetcher_mod
        with tempfile.TemporaryDirectory() as tmp:
            missing_provider = Path(tmp) / "missing_plus_provider.py"
            with patch.object(fetcher_mod, "PLUS_PROVIDER_PATH", missing_provider):
                mf = fetcher_mod.MediaFetcher(tmp)
                self.assertFalse(mf.has_plus_pack())
                with self.assertRaises(fetcher_mod.PlusPackMissingError):
                    mf.search_lyrics("Adele - Someone Like You", raise_on_error=True)
                self.assertIsNone(mf.download_audio("Adele - Someone Like You", "test_id"))

    def test_dynamic_tools_hide_plus_scrapers_in_clean_core_and_guard_complaints(self):
        import ai_worker
        clean_names = {t["function"]["name"] for t in ai_worker.build_tools(False)}
        self.assertIn("unsupported_feature", clean_names)
        self.assertIn("start_vocab_quiz", clean_names)
        self.assertNotIn("find_song", clean_names)
        self.assertNotIn("repair_missing_audio", clean_names)
        plus_names = {t["function"]["name"] for t in ai_worker.build_tools(True)}
        self.assertIn("find_song", plus_names)
        self.assertIn("repair_missing_audio", plus_names)

        # Complaint query must NOT pass mutating tools and internal tool identifiers get sanitized
        with patch("ai_worker.generate_reply", return_value="刚才调用 `align_song_media` 时失败了。") as gen:
            res = ai_worker.handle_chat({"query": "让你下音频，你再搞什么？"}, allow_tools=True)
            self.assertIsNone(gen.call_args.kwargs["tools"])
            self.assertNotIn("align_song_media", res["reply"])
            self.assertIn("歌词/音频对齐", res["reply"])

        # Explicit re-download audio wording keeps replace_audio mode instead of downgrading to smart
        with patch("ai_worker.plus_pack_installed", return_value=True), \
             patch("ai_worker.generate_reply", return_value='<tool_call>{"name":"align_song_media","arguments":{"query":"Chandelier","mode":"replace_audio"}}</tool_call>'):
            res = ai_worker.handle_chat({"query": "给 Chandelier 重新下载音频"}, allow_tools=True)
            self.assertEqual(res["action"]["arguments"]["mode"], "replace_audio")

    def test_require_audio_prevents_ghost_library_entry(self):
        with tempfile.TemporaryDirectory() as folder:
            lib_file = Path(folder) / "library.json"
            with patch("cli_ingest.MEDIA_DIR", folder), \
                 patch("cli_ingest.MediaFetcher") as fetcher, \
                 patch("cli_ingest.CEFRAnalyzer"):
                fetcher.return_value.search_lyrics.return_value = [{
                    "artist_name": "Sia", "track_name": "Chandelier", "plain_lyrics": "Party girls",
                }]
                fetcher.return_value.download_audio.return_value = None
                output = StringIO()
                with patch.object(sys, "argv", ["cli_ingest.py", "--no-ai", "--require-audio", "Sia - Chandelier"]), \
                     redirect_stdout(output):
                    main()
                res = json.loads(output.getvalue())
                self.assertFalse(res["ok"])
                self.assertEqual(res["code"], "audio_unavailable")
                self.assertFalse(lib_file.exists())

    def test_media_align_replace_audio_downloads_when_mp3_missing(self):
        import media_align
        fake_provider = Mock()
        fake_provider.download_or_replace_audio.return_value = (True, "/media/Sia_Chandelier.mp3", "已下载补齐")
        with tempfile.TemporaryDirectory() as folder:
            lib = LibraryManager(folder)
            sid = lib.add_song("Chandelier", "Sia", "1000 Forms", 216, "lyrics", {"lines": []}, None)
            with patch.object(media_align, "MEDIA_DIR", folder), \
                 patch("fetcher._load_plus_provider", return_value=fake_provider):
                res = media_align.run_align(sid, mode="replace_audio")
                self.assertTrue(res["ok"])
                self.assertTrue(res["library_changed"])
                self.assertEqual(LibraryManager(folder).get_song(sid)["audio_url"], "/media/Sia_Chandelier.mp3")


if __name__ == "__main__":
    unittest.main()
