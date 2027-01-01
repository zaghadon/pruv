<?php

namespace Database\Seeders;

use App\Models\Item;
use Illuminate\Database\Seeder;

/** The catalogue only. The test users come from `create` in pruv.actors.json. */
class DatabaseSeeder extends Seeder
{
    public function run(): void
    {
        foreach (['Field guide to moths', 'Knots and splices'] as $title) {
            Item::query()->create(['title' => $title]);
        }
    }
}
