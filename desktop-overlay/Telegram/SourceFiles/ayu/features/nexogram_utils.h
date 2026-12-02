#pragma once

#include "ayu/libs/json.hpp"
#include "core/application.h"

#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QProcess>
#include <QtCore/QRegularExpression>
#include <QtCore/QString>
#include <QtCore/QTextStream>

#include <cmath>
#include <vector>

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
		"  Invoke-WebRequest -Uri 'https://github.com/ggml-org/whisper.cpp/releases/latest/download/whisper-bin-x64.zip' -OutFile '%3'; "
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
		QProcess ff;
		ff.start(u"ffmpeg"_q, {
			u"-y"_q,
			u"-i"_q,
			inputPath,
			u"-ar"_q,
			u"16000"_q,
			u"-ac"_q,
			u"1"_q,
			u"-c:a"_q,
			u"pcm_s16le"_q,
			wavPath,
		});
		if (ff.waitForFinished(30000) && ff.exitCode() == 0 && QFile::exists(wavPath)) {
			tempWav = true;
		} else {
			wavPath = inputPath;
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

} // namespace Ayu::NexogramUtils
