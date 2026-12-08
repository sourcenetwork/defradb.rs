import SwiftUI

#if WITH_DEFRA
import DefraFFI
#endif

@main
struct SizeProbe: App {
    var body: some Scene {
        WindowGroup {
            Button("Run query", action: runQuery)
        }
    }

    private func runQuery() {
        #if WITH_DEFRA
        var opened = defra_node_new(DefraNodeInitOptions())
        let node = opened.node_ptr
        defra_new_node_result_free(&opened)
        guard node != 0 else { return }
        defer {
            var closed = defra_node_close(node)
            defra_result_free(&closed)
        }

        var added = defra_collection_add(node, "type Item { name: String }", DefraCollectionAddOptions())
        let status = added.status
        defra_result_free(&added)
        guard status == 0 else { return }

        var queried = defra_query_execute(node, "{ Item { name } }", DefraQueryOptions())
        defra_result_free(&queried)
        #endif
    }
}
