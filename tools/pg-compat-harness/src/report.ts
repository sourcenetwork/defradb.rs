export interface TestResult {
  name: string;
  passed: boolean;
  error?: string;
}

interface CategoryResult {
  category: string;
  results: TestResult[];
  passed: boolean;
  duration: number;
}

export type Cleanup = () => Promise<void>;

export interface Category {
  name: string;
  run: (results: TestResult[]) => Promise<void | Cleanup>;
}

export async function runCategories(categories: Category[], log: (line: string) => void = console.log) {
  const categoryResults: CategoryResult[] = [];
  let totalPassed = 0;
  let totalFailed = 0;

  for (const cat of categories) {
    const start = performance.now();
    // The runner owns the completed checks even if the category rejects.
    const results: TestResult[] = [];
    let phase = "category setup";
    try {
      const cleanup = await cat.run(results);
      if (cleanup) {
        phase = "category cleanup";
        await cleanup();
      }
    } catch (e) {
      results.push({ name: phase, passed: false, error: e instanceof Error ? e.message : String(e) });
    }
    const duration = performance.now() - start;

    const passCount = results.reduce((count, r) => count + Number(r.passed), 0);
    const passed = passCount === results.length;
    categoryResults.push({ category: cat.name, results, passed, duration });

    const icon = passed ? "PASS" : "FAIL";
    const failCount = results.length - passCount;
    totalPassed += passCount;
    totalFailed += failCount;

    log(
      `\n[${icon}] ${cat.name}  (${passCount}/${results.length} tests, ${duration.toFixed(0)}ms)`
    );

    for (const r of results) {
      if (r.passed) {
        log(`  + ${r.name}`);
      } else {
        log(`  - ${r.name}: ${r.error}`);
      }
    }
  }

  // Summary
  log("\n" + "=".repeat(60));
  log("SUMMARY");
  log("=".repeat(60));

  for (const cr of categoryResults) {
    const icon = cr.passed ? "PASS" : "FAIL";
    log(`  [${icon}] ${cr.category}`);
  }

  const totalTests = totalPassed + totalFailed;
  const allPassed = totalFailed === 0;
  log(
    `\n${totalPassed}/${totalTests} tests passed across ${categoryResults.length} categories`
  );

  return { categoryResults, allPassed };
}
