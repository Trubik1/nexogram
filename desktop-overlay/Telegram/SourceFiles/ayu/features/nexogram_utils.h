#pragma once

#include "ayu/libs/json.hpp"
#include "core/application.h"

#include <QtCore/QCryptographicHash>
#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QProcess>
#include <QtCore/QRandomGenerator>
#include <QtCore/QRegularExpression>
#include <QtCore/QString>
#include <QtCore/QTextStream>

#include <cmath>
#include <cstring>
#include <vector>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>
}

namespace Ayu::NexogramUtils {

inline QString ModelsDir() {
	const auto dir = cWorkingDir() + u"tdata/models"_q;
	QDir().mkpath(dir);
	return dir;
}

inline QString WhisperModelPath() {
	return ModelsDir() + u"/ggml-tiny-q5_1.bin"_q;
}

inline QString WhisperCliPath() {
	return ModelsDir() + u"/whisper-cli.exe"_q;
}

inline bool IsWhisperReady() {
	return QFile::exists(WhisperModelPath()) && QFile::exists(WhisperCliPath());
}

inline bool DownloadWhisperBlocking(QString *outError = nullptr) {
	const auto dir = ModelsDir();
	const auto modelPath = WhisperModelPath();
	const auto cliPath = WhisperCliPath();
	const auto zipPath = dir + u"/whisper-bin.zip"_q;

	const QString psScript = QString(
		"$ErrorActionPreference = 'Stop'; "
		"[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; "
		"if (!(Test-Path '%1')) { "
		"  Invoke-WebRequest -Uri 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny-q5_1.bin' -OutFile '%1'; "
		"} "
		"if (!(Test-Path '%2')) { "
		"  Invoke-WebRequest -Uri 'https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip' -OutFile '%3'; "
		"  Expand-Archive -Force -Path '%3' -DestinationPath '%4'; "
		"  Remove-Item -Force -ErrorAction SilentlyContinue '%3'; "
		"  $found = Get-ChildItem -Path '%4' -Recurse -Filter 'whisper-cli.exe' | Select-Object -First 1; "
		"  if ($found -and $found.DirectoryName -ne '%4') { "
		"    Copy-Item -Force (Join-Path $found.DirectoryName '*.exe') '%4'; "
		"    Copy-Item -Force (Join-Path $found.DirectoryName '*.dll') '%4'; "
		"  } "
		"}")
		.arg(modelPath, cliPath, zipPath, dir);

	QProcess proc;
	proc.start(u"powershell.exe"_q, {
		u"-NoProfile"_q,
		u"-ExecutionPolicy"_q,
		u"Bypass"_q,
		u"-Command"_q,
		psScript,
	});
	if (!proc.waitForFinished(180000) || proc.exitCode() != 0) {
		if (outError) {
			*outError = QString::fromUtf8(proc.readAllStandardError()).trimmed();
			if (outError->isEmpty()) {
				*outError = u"Failed to download Whisper model or CLI"_q;
			}
		}
		return false;
	}
	return IsWhisperReady();
}

inline bool DecodeToWav16kBlocking(const QString &inputPath, const QString &wavOutPath) {
	AVFormatContext *fmt = nullptr;
	const auto utf8 = inputPath.toUtf8();
	if (avformat_open_input(&fmt, utf8.constData(), nullptr, nullptr) < 0 || !fmt) {
		return false;
	}
	if (avformat_find_stream_info(fmt, nullptr) < 0) {
		avformat_close_input(&fmt);
		return false;
	}
	int streamIdx = -1;
	const AVCodec *codec = nullptr;
	for (unsigned i = 0; i < fmt->nb_streams; ++i) {
		if (fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
			streamIdx = static_cast<int>(i);
			codec = avcodec_find_decoder(fmt->streams[i]->codecpar->codec_id);
			break;
		}
	}
	if (streamIdx < 0 || !codec) {
		avformat_close_input(&fmt);
		return false;
	}
	AVCodecContext *dec = avcodec_alloc_context3(codec);
	if (!dec || avcodec_parameters_to_context(dec, fmt->streams[streamIdx]->codecpar) < 0
		|| avcodec_open2(dec, codec, nullptr) < 0) {
		if (dec) avcodec_free_context(&dec);
		avformat_close_input(&fmt);
		return false;
	}
	SwrContext *swr = nullptr;
	AVChannelLayout outLayout = AV_CHANNEL_LAYOUT_MONO;
	if (swr_alloc_set_opts2(
			&swr,
			&outLayout,
			AV_SAMPLE_FMT_S16,
			16000,
			&dec->ch_layout,
			dec->sample_fmt,
			dec->sample_rate,
			0,
			nullptr) < 0 || !swr || swr_init(swr) < 0) {
		if (swr) swr_free(&swr);
		avcodec_free_context(&dec);
		avformat_close_input(&fmt);
		return false;
	}

	std::vector<int16_t> pcm;
	AVPacket *pkt = av_packet_alloc();
	AVFrame *frame = av_frame_alloc();
	while (av_read_frame(fmt, pkt) >= 0) {
		if (pkt->stream_index == streamIdx && avcodec_send_packet(dec, pkt) >= 0) {
			while (avcodec_receive_frame(dec, frame) >= 0) {
				const int outSamples = av_rescale_rnd(
					swr_get_delay(swr, dec->sample_rate) + frame->nb_samples,
					16000,
					dec->sample_rate,
					AV_ROUND_UP);
				if (outSamples > 0) {
					const size_t prev = pcm.size();
					pcm.resize(prev + static_cast<size_t>(outSamples));
					uint8_t *outPtr = reinterpret_cast<uint8_t*>(pcm.data() + prev);
					const int converted = swr_convert(
						swr,
						&outPtr,
						outSamples,
						const_cast<const uint8_t**>(frame->extended_data),
						frame->nb_samples);
					if (converted > 0) {
						pcm.resize(prev + static_cast<size_t>(converted));
					} else {
						pcm.resize(prev);
					}
				}
			}
		}
		av_packet_unref(pkt);
	}
	av_frame_free(&frame);
	av_packet_free(&pkt);
	swr_free(&swr);
	avcodec_free_context(&dec);
	avformat_close_input(&fmt);

	if (pcm.empty()) {
		return false;
	}

	QFile out(wavOutPath);
	if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
		return false;
	}
	const uint32_t dataBytes = static_cast<uint32_t>(pcm.size() * sizeof(int16_t));
	const uint32_t riffSize = 36 + dataBytes;
	const uint16_t audioFmt = 1;
	const uint16_t channels = 1;
	const uint32_t sampleRate = 16000;
	const uint32_t byteRate = 32000;
	const uint16_t blockAlign = 2;
	const uint16_t bitsPerSample = 16;

	out.write("RIFF", 4);
	out.write(reinterpret_cast<const char*>(&riffSize), 4);
	out.write("WAVEfmt ", 8);
	const uint32_t fmtSize = 16;
	out.write(reinterpret_cast<const char*>(&fmtSize), 4);
	out.write(reinterpret_cast<const char*>(&audioFmt), 2);
	out.write(reinterpret_cast<const char*>(&channels), 2);
	out.write(reinterpret_cast<const char*>(&sampleRate), 4);
	out.write(reinterpret_cast<const char*>(&byteRate), 4);
	out.write(reinterpret_cast<const char*>(&blockAlign), 2);
	out.write(reinterpret_cast<const char*>(&bitsPerSample), 2);
	out.write("data", 4);
	out.write(reinterpret_cast<const char*>(&dataBytes), 4);
	out.write(reinterpret_cast<const char*>(pcm.data()), dataBytes);
	return true;
}

inline QString TranscribeAudioBlocking(const QString &inputPath, QString *outError = nullptr) {
	if (!IsWhisperReady()) {
		if (outError) *outError = u"Whisper model not installed"_q;
		return QString();
	}
	QString wavPath = inputPath;
	bool tempWav = false;
	if (!inputPath.endsWith(u".wav"_q, Qt::CaseInsensitive)) {
		wavPath = ModelsDir() + u"/tmp_transcribe.wav"_q;
		QFile::remove(wavPath);
		if (DecodeToWav16kBlocking(inputPath, wavPath)) {
			tempWav = true;
		} else {
			if (outError) *outError = u"Failed to decode audio to 16kHz WAV"_q;
			return QString();
		}
	}

	QProcess proc;
	proc.setWorkingDirectory(ModelsDir());
	proc.start(WhisperCliPath(), {
		u"-m"_q,
		WhisperModelPath(),
		u"-l"_q,
		u"auto"_q,
		u"-nt"_q,
		u"-f"_q,
		wavPath,
	});
	const bool finished = proc.waitForFinished(60000);
	if (tempWav) {
		QFile::remove(wavPath);
	}
	if (!finished || proc.exitCode() != 0) {
		if (outError) {
			*outError = QString::fromUtf8(proc.readAllStandardError()).trimmed();
			if (outError->isEmpty()) {
				*outError = u"Whisper execution failed (ensure ffmpeg is in PATH for .ogg/.mp4)"_q;
			}
		}
		return QString();
	}
	return QString::fromUtf8(proc.readAllStandardOutput()).trimmed();
}

namespace detail {

class MathParser {
public:
	explicit MathParser(const QString &s) : _s(s) {}

	bool parse(double &out) {
		_pos = 0;
		out = parseExpr();
		skipWs();
		return _ok && _pos == _s.size() && std::isfinite(out);
	}

private:
	void skipWs() {
		while (_pos < _s.size() && _s[_pos].isSpace()) ++_pos;
	}

	double parseExpr() {
		double v = parseTerm();
		while (_ok) {
			skipWs();
			if (_pos < _s.size() && (_s[_pos] == '+' || _s[_pos] == '-')) {
				const QChar op = _s[_pos++];
				const double rhs = parseTerm();
				v = (op == '+') ? (v + rhs) : (v - rhs);
			} else {
				break;
			}
		}
		return v;
	}

	double parseTerm() {
		double v = parseFactor();
		while (_ok) {
			skipWs();
			if (_pos < _s.size() && (_s[_pos] == '*' || _s[_pos] == '/')) {
				const QChar op = _s[_pos++];
				const double rhs = parseFactor();
				if (op == '/') {
					if (rhs == 0.0) { _ok = false; return 0.0; }
					v /= rhs;
				} else {
					v *= rhs;
				}
			} else {
				break;
			}
		}
		return v;
	}

	double parseFactor() {
		skipWs();
		if (_pos < _s.size() && (_s[_pos] == '+' || _s[_pos] == '-')) {
			const QChar sign = _s[_pos++];
			const double v = parseFactor();
			return (sign == '-') ? -v : v;
		}
		if (_pos < _s.size() && _s[_pos] == '(') {
			++_pos;
			const double v = parseExpr();
			skipWs();
			if (_pos >= _s.size() || _s[_pos] != ')') {
				_ok = false;
				return 0.0;
			}
			++_pos;
			return v;
		}
		const int start = _pos;
		bool seenDot = false;
		while (_pos < _s.size() && (_s[_pos].isDigit() || (_s[_pos] == '.' && !seenDot))) {
			if (_s[_pos] == '.') seenDot = true;
			++_pos;
		}
		if (start == _pos) {
			_ok = false;
			return 0.0;
		}
		bool okNum = false;
		const double val = _s.mid(start, _pos - start).toDouble(&okNum);
		if (!okNum) _ok = false;
		return val;
	}

	QString _s;
	int _pos = 0;
	bool _ok = true;
};

} // namespace detail

inline QString SnippetsPath() {
	return cWorkingDir() + u"tdata/nexogram_snippets.json"_q;
}

inline nlohmann::json LoadSnippets() {
	QFile f(SnippetsPath());
	if (f.open(QIODevice::ReadOnly)) {
		auto j = nlohmann::json::parse(f.readAll().toStdString(), nullptr, false);
		if (j.is_object()) return j;
	}
	return nlohmann::json::object();
}

inline void SaveSnippets(const nlohmann::json &obj) {
	QFile f(SnippetsPath());
	if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
		f.write(QByteArray::fromStdString(obj.dump(2)));
	}
}

inline void ApplyTextCommands(QString &text) {
	const auto trimmed = text.trimmed();
	if (trimmed == u"/shrug"_q) {
		text = u"¯\\_(ツ)_/¯"_q;
		return;
	}
	if (trimmed == u"/flip"_q) {
		text = u"(╯°□°)╯︵ ┻━┻"_q;
		return;
	}
	if (trimmed == u"/lenny"_q) {
		text = u"( ͡° ͜ʖ ͡°)"_q;
		return;
	}
	if (trimmed.startsWith(u".calc "_q, Qt::CaseInsensitive)) {
		const auto expr = trimmed.mid(6).trimmed();
		double res = 0.0;
		detail::MathParser parser(expr);
		if (parser.parse(res)) {
			if (std::abs(res - std::round(res)) < 1e-9) {
				text = QString::number(static_cast<long long>(std::llround(res)));
			} else {
				text = QString::number(res, 'g', 10);
			}
			return;
		}
	}
	const auto snippets = LoadSnippets();
	const auto key = trimmed.toStdString();
	if (snippets.contains(key) && snippets[key].is_string()) {
		text = QString::fromStdString(snippets[key].get<std::string>());
	}
}

inline bool ImportExteraPlugin(const QString &filePath, QString *outSummary) {
	QFile f(filePath);
	if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) {
		if (outSummary) *outSummary = u"Не удалось открыть файл плагина"_q;
		return false;
	}
	const QString content = QString::fromUtf8(f.readAll());
	QString pluginName = QFileInfo(filePath).baseName();
	QRegularExpression nameRe(uR"(__name__\s*=\s*["']([^"']+)["'])"_q);
	if (const auto m = nameRe.match(content); m.hasMatch()) {
		pluginName = m.captured(1);
	}

	auto snippets = LoadSnippets();
	int importedCount = 0;

	// Extract simple command/replacement pairs like ".cmd": "value" or replace("a", "b")
	QRegularExpression dictRe(uR"(["']([./!][a-zA-Z0-9_]{1,24})["']\s*:\s*["']([^"'\r\n]{1,200})["'])"_q);
	auto it = dictRe.globalMatch(content);
	while (it.hasNext()) {
		const auto m = it.next();
		snippets[m.captured(1).toStdString()] = m.captured(2).toStdString();
		++importedCount;
	}

	QRegularExpression replRe(uR"(replace\(\s*["']([./!][^"'\r\n]{1,30})["']\s*,\s*["']([^"'\r\n]{1,200})["']\s*\))"_q);
	auto it2 = replRe.globalMatch(content);
	while (it2.hasNext()) {
		const auto m = it2.next();
		snippets[m.captured(1).toStdString()] = m.captured(2).toStdString();
		++importedCount;
	}

	SaveSnippets(snippets);

	const bool usesAndroidUi = content.contains(u"org.telegram"_q) || content.contains(u"android."_q);
	if (outSummary) {
		if (importedCount > 0) {
			*outSummary = QString("Плагин «%1»: импортировано %2 команд").arg(pluginName).arg(importedCount);
		} else if (usesAndroidUi) {
			*outSummary = QString("Плагин «%1» использует Android UI (Java API) — текстовые команды не найдены").arg(pluginName);
		} else {
			*outSummary = QString("Плагин «%1» прочитан (0 простых текстовых команд)").arg(pluginName);
		}
	}
	return true;
}

inline QString HashPasswordWithSalt(const QString &password) {
	QByteArray salt(16, Qt::Uninitialized);
	for (int i = 0; i < 4; ++i) {
		const quint32 v = QRandomGenerator::global()->generate();
		std::memcpy(salt.data() + i * 4, &v, 4);
	}
	const QByteArray digest = QCryptographicHash::hash(
		salt + password.toUtf8(),
		QCryptographicHash::Sha256);
	return QString::fromLatin1(salt.toHex())
		+ QChar('$')
		+ QString::fromLatin1(digest.toHex());
}

inline bool VerifyPasswordHash(const QString &password, const QString &stored) {
	const int sep = stored.indexOf(QChar('$'));
	if (sep <= 0) {
		return false;
	}
	const QByteArray salt = QByteArray::fromHex(stored.left(sep).toLatin1());
	const QByteArray expected = QByteArray::fromHex(stored.mid(sep + 1).toLatin1());
	if (salt.isEmpty() || expected.isEmpty()) {
		return false;
	}
	const QByteArray actual = QCryptographicHash::hash(
		salt + password.toUtf8(),
		QCryptographicHash::Sha256);
	if (actual.size() != expected.size()) {
		return false;
	}
	unsigned char diff = 0;
	for (int i = 0; i < actual.size(); ++i) {
		diff |= static_cast<unsigned char>(actual[i])
			^ static_cast<unsigned char>(expected[i]);
	}
	return diff == 0;
}

inline QString GenerateRecoveryKey() {
	static constexpr char kAlphabet[] = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
	constexpr int kAlphabetSize = sizeof(kAlphabet) - 1;
	QString key = u"NXG"_q;
	for (int group = 0; group < 3; ++group) {
		key += QChar('-');
		for (int i = 0; i < 4; ++i) {
			const quint32 idx = QRandomGenerator::global()->bounded(kAlphabetSize);
			key += QChar::fromLatin1(kAlphabet[idx]);
		}
	}
	return key;
}

} // namespace Ayu::NexogramUtils
