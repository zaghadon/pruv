<?php

namespace Database\Seeders;

use App\Models\Team;
use Illuminate\Database\Seeder;

/** Test users only. pruv.actors.json lists the same ones. */
class DatabaseSeeder extends Seeder
{
    public function run(): void
    {
        $people = json_decode((string) file_get_contents(base_path('pruv.actors.json')), true)['actors'];
        foreach ($people as $person) {
            Team::firstOrCreate(['name' => $person['tenant']])->members()->create([
                'name' => $person['alias'],
                'email' => $person['identifier'],
                'password' => $person['password'],
                'role' => $person['role'],
            ]);
        }
    }
}
