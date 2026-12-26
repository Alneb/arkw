// arkw ↔ libxapian shim: a tiny C ABI over the few Xapian calls arkw needs.
//
// Why a shim: Xapian is a C++ API (classes, exceptions, std::string); Rust can
// only call a C ABI. Every entry point here catches *all* exceptions — a C++
// exception unwinding into Rust is undefined behaviour — and reports them as a
// malloc'd message through `char** err` (free with arkw_free).
//
// Ownership: strings returned as `char*` are malloc'd and NOT NUL-terminated
// semantics-wise (binary-safe; length via `size_t* len`), but a trailing NUL is
// added for convenience. Free with arkw_free. Handles are freed with their
// own *_free function.

#include <xapian.h>

#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <sstream>
#include <stdexcept>
#include <string>
#include <unistd.h>

namespace {

char* dup_bytes(const std::string& s, size_t* len) {
    char* p = static_cast<char*>(std::malloc(s.size() + 1));
    if (!p) return nullptr;
    std::memcpy(p, s.data(), s.size());
    p[s.size()] = '\0';
    if (len) *len = s.size();
    return p;
}

void set_err(char** err, const std::string& msg) {
    if (err) *err = dup_bytes(msg, nullptr);
}

// Run `f`, converting any exception into *err. Returns `fallback` on error.
template <typename T, typename F>
T guarded(char** err, T fallback, F f) {
    try {
        return f();
    } catch (const Xapian::Error& e) {
        set_err(err, e.get_description());
    } catch (const std::exception& e) {
        set_err(err, e.what());
    } catch (...) {
        set_err(err, "unknown C++ exception");
    }
    return fallback;
}

}  // namespace

extern "C" {

struct arkw_db {
    Xapian::Database db;
};

// A result page. Keeps the stemmer alive because MSet::snippet needs it to
// highlight stemmed matches; the MSet itself keeps its Enquire internals.
struct arkw_mset {
    Xapian::MSet mset;
    Xapian::Stem stem;
};

void arkw_free(char* p) { std::free(p); }

// Open a single-file (glass) database embedded at byte `offset` of `fd`.
// Xapian reads from the fd's *current* position and takes ownership of the
// fd (closes it), so callers pass a dup() they no longer use.
arkw_db* arkw_db_open(int fd, uint64_t offset, char** err) {
    return guarded<arkw_db*>(err, nullptr, [&]() -> arkw_db* {
        if (lseek(fd, static_cast<off_t>(offset), SEEK_SET) < 0) {
            close(fd);
            throw std::runtime_error("lseek to embedded index failed");
        }
        return new arkw_db{Xapian::Database(fd)};
    });
}

void arkw_db_free(arkw_db* db) { delete db; }

uint32_t arkw_db_doccount(const arkw_db* db, char** err) {
    return guarded<uint32_t>(err, 0, [&] { return db->db.get_doccount(); });
}

// User metadata stored in the index (libzim writes `language`, `stopwords`,
// `valuesmap`, `kind`, …). Empty string when the key is absent.
char* arkw_db_metadata(const arkw_db* db, const char* key, size_t* len, char** err) {
    return guarded<char*>(err, nullptr, [&] { return dup_bytes(db->db.get_metadata(key), len); });
}

// How the indexer treated word stems. Real ZIMs come in three styles, and a
// query only matches if it is parsed the same way:
//   0 = unstemmed  — plain words only (e.g. zimit/warc2zim fmhy: `torrenting`)
//   1 = prefixed   — words + "Z"-prefixed stems (TermGenerator STEM_SOME)
//   2 = unprefixed — stems only, no prefix (`climat`, `chang`; modern libzim
//                    Wikipedia ZIMs — libzim always queries with STEM_ALL)
// -1 on error. `lang` is a Xapian stemmer name; without a valid one, 0.
//
// Styles 0 and 2 both lack "Z" terms, so they are told apart by shape: take
// a sample of plain lowercase words and count how many the stemmer would
// still change. An unstemmed English index is full of `-ing`/`-ed`/`-s`
// words (~40% change); a stemmed one is mostly fixed points (~5%).
int arkw_db_stem_style(const arkw_db* db, const char* lang, char** err) {
    return guarded<int>(err, -1, [&]() -> int {
        if (db->db.allterms_begin("Z") != db->db.allterms_end("Z")) return 1;
        Xapian::Stem stem;
        try {
            stem = Xapian::Stem(lang ? lang : "");
        } catch (const Xapian::InvalidArgumentError&) {
            return 0;
        }
        if (stem.is_none()) return 0;
        // Sample: words of >= 5 bytes made of a-z or non-ASCII (UTF-8)
        // bytes, skipping numbers, prefixed terms and punctuation. Start at
        // "a" so the long run of numeric terms is skipped in one seek.
        unsigned sampled = 0, changed = 0;
        auto it = db->db.allterms_begin();
        it.skip_to("a");
        for (; it != db->db.allterms_end() && sampled < 4000; ++it) {
            const std::string t = *it;
            if (t.size() < 5) continue;
            bool word = true;
            for (unsigned char c : t)
                if (!((c >= 'a' && c <= 'z') || c >= 0x80)) { word = false; break; }
            if (!word) continue;
            ++sampled;
            if (stem(t) != t) ++changed;
        }
        if (sampled < 50) return 0;  // too little text to judge: plain query
        return changed * 5 < sampled ? 2 : 0;  // < 20% changed → stemmed
    });
}

// Parse `query` and return results [first, first+max). Mirrors libzim's
// parser setup (AND by default, the index's stopword list, CJK n-grams),
// with the stemming strategy matching the index style from
// arkw_db_stem_style: 0 → none, 1 → STEM_SOME, 2 → STEM_ALL.
// An empty/unknown `lang` means no stemming whatever `style` says.
//
// `mode`: 0 = query syntax, every word required; 1 = plain words, any of them;
// 2 = plain words, all required, the last one possibly unfinished (typing).
// 4 = as 2, but the last word is finished too.
// 3 = only to mark the words in `arkw_mset_snippet`, not to find anything:
// Xapian looks up a text word's stem as "Z" + stem there, whatever the index
// holds, so with style 2 a query that finds pages marks only words that are
// their own stem (`ice`, not `climate`).
// `check_at_least`: how many matches to look at before estimating the total;
// a total below it is exact.
arkw_mset* arkw_db_search(arkw_db* db, const char* query, const char* lang, int style, int mode,
                          uint32_t first, uint32_t max, uint32_t check_at_least, char** err) {
    return guarded<arkw_mset*>(err, nullptr, [&]() -> arkw_mset* {
        Xapian::QueryParser qp;
        qp.set_database(db->db);
        qp.set_default_op(mode == 1 || mode == 3 ? Xapian::Query::OP_OR : Xapian::Query::OP_AND);

        Xapian::Stem stem;
        if (style != 0 && lang && *lang) {
            try {
                stem = Xapian::Stem(lang);
            } catch (const Xapian::InvalidArgumentError&) {
                // Unsupported language: search unstemmed rather than fail.
            }
        }
        qp.set_stemmer(stem);
        qp.set_stemming_strategy(style == 2 ? Xapian::QueryParser::STEM_ALL
                                 : style == 1 ? Xapian::QueryParser::STEM_SOME
                                              : Xapian::QueryParser::STEM_NONE);

        if (mode == 3 && style == 2) qp.set_stemming_strategy(Xapian::QueryParser::STEM_ALL_Z);

        // libzim stores stopwords as newline-separated metadata.
        Xapian::SimpleStopper stopper;
        std::istringstream sw(db->db.get_metadata("stopwords"));
        for (std::string w; std::getline(sw, w);)
            if (!w.empty()) stopper.add(w);
        qp.set_stopper(&stopper);

        // FLAG_CJK_NGRAM: libzim indexes CJK text as n-grams, so queries
        // must be split the same way. FLAG_DEFAULT keeps AND/OR/NOT and +/-
        // (libzim drops these; they cost nothing). Phrases parse but act
        // like AND: libzim indexes store no positional information.
        const unsigned plain = Xapian::QueryParser::FLAG_CJK_NGRAM;
        Xapian::Query q;
        if (mode == 0) {
            try {
                q = qp.parse_query(query, plain | Xapian::QueryParser::FLAG_DEFAULT);
            } catch (const Xapian::QueryParserError&) {
                // "AND cats", a lone "-": words that look like syntax.
                q = qp.parse_query(query, plain);
            }
        } else {
            if (mode == 2) {
                // "c" on a large index expands to a great many words.
                qp.set_max_expansion(200, Xapian::Query::WILDCARD_LIMIT_MOST_FREQUENT,
                                     Xapian::QueryParser::FLAG_PARTIAL);
            }
            q = qp.parse_query(query,
                               mode == 2 ? plain | Xapian::QueryParser::FLAG_PARTIAL : plain);
        }
        Xapian::Enquire enq(db->db);
        enq.set_query(q);
        return new arkw_mset{enq.get_mset(first, max, check_at_least), stem};
    });
}

// Everything about one document: its number comes from `arkw_mset_docid`, and the
// database may be another handle than the one that searched, so that several
// threads (one handle each) can read documents at once.
uint32_t arkw_mset_docid(const arkw_mset* m, uint32_t i) { return *(m->mset.begin() + i); }

char* arkw_db_doc_data(const arkw_db* db, uint32_t docid, size_t* len, char** err) {
    return guarded<char*>(err, nullptr,
                          [&] { return dup_bytes(db->db.get_document(docid).get_data(), len); });
}

char* arkw_db_doc_value(const arkw_db* db, uint32_t docid, uint32_t slot, size_t* len, char** err) {
    return guarded<char*>(err, nullptr,
                          [&] { return dup_bytes(db->db.get_document(docid).get_value(slot), len); });
}

void arkw_mset_free(arkw_mset* m) { delete m; }

uint32_t arkw_mset_size(const arkw_mset* m) { return m->mset.size(); }

uint32_t arkw_mset_estimate(const arkw_mset* m) { return m->mset.get_matches_estimated(); }

// 1 if the estimate above is the true number of matches.
int arkw_mset_exact(const arkw_mset* m) {
    return m->mset.get_matches_lower_bound() == m->mset.get_matches_upper_bound();
}

// The words of the index that start with `prefix`, as "word\tfrequency\n"
// lines: the vocabulary a misspelt word is compared with. Reads at most `max`
// terms and keeps those of `min_len`..`max_len` bytes.
char* arkw_db_words(const arkw_db* db, const char* prefix, size_t min_len, size_t max_len,
                    uint32_t max, size_t* len, char** err) {
    return guarded<char*>(err, nullptr, [&] {
        std::string out;
        uint32_t seen = 0;
        for (auto it = db->db.allterms_begin(prefix);
             it != db->db.allterms_end(prefix) && seen < max; ++it, ++seen) {
            const std::string t = *it;
            if (t.size() < min_len || t.size() > max_len) continue;
            out += t;
            out += '\t';
            out += std::to_string(it.get_termfreq());
            out += '\n';
        }
        return dup_bytes(out, len);
    });
}

int32_t arkw_mset_percent(const arkw_mset* m, uint32_t i) {
    return (m->mset.begin() + i).get_percent();
}

// Highlighted snippet of `text` (the article's plain text) for this query.
// Matches are wrapped in the control bytes \x01…\x02 (never present in text
// extracted from HTML) instead of <b>…</b>: Xapian does not HTML-escape `text`,
// so the Rust side escapes the whole snippet first and only then turns the
// markers into <mark>…</mark>. Omitted text is marked with "…".
char* arkw_mset_snippet(const arkw_mset* m, const char* text, size_t text_len, size_t max_len,
                        size_t* len, char** err) {
    return guarded<char*>(err, nullptr, [&] {
        // Without SNIPPET_BACKGROUND_MODEL, the default: to prefer sentences with
        // rare words, it looks up every word of the text in the index. That was
        // thousands of reads per result, and nine tenths of the time.
        std::string s = m->mset.snippet(std::string(text, text_len), max_len, m->stem,
                                         Xapian::MSet::SNIPPET_EXHAUSTIVE,
                                         "\x01", "\x02", "\xe2\x80\xa6");
        return dup_bytes(s, len);
    });
}

}  // extern "C"
